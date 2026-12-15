//! 令牌记录、字段级门禁，以及 `CapabilityStore` 上的持久化与审计（明文只在签发时出现一次）。

use crate::audit::IntoAuditOrigin;
use crate::canonical::sha256_hex;
use crate::config::{AgentPrincipal, TenantPolicy, is_principal_id};
use crate::errors::McpError;
use crate::registry::{AdminChange, CapabilityStore};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Row};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 明文 token 前缀：客户端/日志可据此识别 token 类型（前缀本身不是秘密）。
pub const TOKEN_PLAINTEXT_PREFIX: &str = "jumcp_";
/// 名称/来源长度上限（按字符计）。
pub const TOKEN_FIELD_MAX: usize = 64;
/// 引导令牌的固定名称：运维据此辨认"从 JUMCP_AGENT_TOKENS 导入"的记录。
pub const BOOTSTRAP_TOKEN_NAME: &str = "环境引导令牌";

pub const TOKEN_STATUS_ACTIVE: &str = "active";
pub const TOKEN_STATUS_REVOKED: &str = "revoked";
pub const TOKEN_STATUS_EXPIRED: &str = "expired";

/// `access_tokens` 的一行。故意不 derive Debug：避免把 `token_hash` 打进日志。
#[derive(Clone)]
pub struct AccessTokenRecord {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub token_prefix: String,
    pub tenant: String,
    pub role: String,
    pub groups: Vec<String>,
    pub source: String,
    pub caller: String,
    pub enabled: bool,
    pub created_at: String,
    pub created_by: String,
    /// 空串 = 无过期时间（输出层转 null）。
    pub expires_at: String,
    /// 空串 = 未撤销。
    pub revoked_at: String,
    pub last_used_at: String,
}

impl std::fmt::Debug for AccessTokenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessTokenRecord")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("token_prefix", &self.token_prefix)
            .field("role", &self.role)
            .field("revoked", &!self.revoked_at.is_empty())
            .finish_non_exhaustive()
    }
}

impl AccessTokenRecord {
    pub fn status_at(&self, now: DateTime<Utc>) -> &'static str {
        if !self.revoked_at.is_empty() {
            TOKEN_STATUS_REVOKED
        } else if self.is_expired_at(now) {
            TOKEN_STATUS_EXPIRED
        } else {
            TOKEN_STATUS_ACTIVE
        }
    }

    pub fn status(&self) -> &'static str {
        self.status_at(Utc::now())
    }

    fn is_expired_at(&self, now: DateTime<Utc>) -> bool {
        if self.expires_at.is_empty() {
            return false;
        }
        match parse_rfc3339(&self.expires_at) {
            // 存储值不可解析按过期处理（fail-closed），绝不让损坏行变成永久有效 token。
            Some(at) => at <= now,
            None => true,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "token_prefix": self.token_prefix,
            "tenant": self.tenant,
            "role": self.role,
            "groups": self.groups,
            "source": self.source,
            "caller": self.caller,
            "status": self.status(),
            "created_at": self.created_at,
            "created_by": self.created_by,
            "expires_at": null_if_empty(&self.expires_at),
            "last_used_at": null_if_empty(&self.last_used_at),
            "revoked_at": null_if_empty(&self.revoked_at),
        })
    }
}

fn null_if_empty(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    }
}

fn parse_rfc3339(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// 创建令牌的入参（角色/组的**策略成员资格**由调用方在合并策略上校验）。
#[derive(Debug, Clone)]
pub struct NewAccessToken {
    pub name: String,
    pub role: String,
    pub groups: Vec<String>,
    pub source: String,
    pub caller: String,
    pub expires_at: Option<String>,
    pub tenant: String,
    pub created_by: String,
}

impl NewAccessToken {
    /// 与策略无关的字段门禁：字段级非法一律 400（`MCP_VALIDATION_ERROR`）。
    pub fn validate(&self) -> Result<(), McpError> {
        let name = self.name.trim();
        let name_len = name.chars().count();
        if name_len == 0 || name_len > TOKEN_FIELD_MAX {
            return Err(McpError::new(
                "MCP_VALIDATION_ERROR",
                json!({"field": "name", "min": 1, "max": TOKEN_FIELD_MAX, "len": name_len}),
            ));
        }
        if self.role.trim().is_empty() {
            return Err(McpError::new(
                "MCP_VALIDATION_ERROR",
                json!({"field": "role", "hint": "role 必填"}),
            ));
        }
        if !is_principal_id(&self.caller) {
            return Err(McpError::new(
                "MCP_VALIDATION_ERROR",
                json!({"field": "caller", "rule": "^[a-z0-9._-]{2,32}$", "value": self.caller}),
            ));
        }
        if !valid_source(&self.source) {
            return Err(McpError::new(
                "MCP_VALIDATION_ERROR",
                json!({"field": "source", "rule": "^[a-z0-9._-]{1,64}$", "value": self.source}),
            ));
        }
        if self.groups.is_empty() {
            return Err(McpError::new(
                "MCP_VALIDATION_ERROR",
                json!({"field": "groups", "hint": "groups 不能为空"}),
            ));
        }
        if let Some(expires_at) = &self.expires_at {
            let Some(at) = parse_rfc3339(expires_at) else {
                return Err(McpError::new(
                    "MCP_VALIDATION_ERROR",
                    json!({"field": "expires_at", "hint": "必须是 RFC3339 时间", "value": expires_at}),
                ));
            };
            if at <= Utc::now() {
                return Err(McpError::new(
                    "MCP_VALIDATION_ERROR",
                    json!({"field": "expires_at", "hint": "过期时间必须晚于当前时间", "value": expires_at}),
                ));
            }
        }
        Ok(())
    }
}

fn valid_source(source: &str) -> bool {
    let len = source.chars().count();
    (1..=TOKEN_FIELD_MAX).contains(&len)
        && source.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// 创建成功的结果：明文只在这里出现一次。
#[derive(Clone)]
pub struct IssuedAccessToken {
    pub token: String,
    pub record: AccessTokenRecord,
}

impl std::fmt::Debug for IssuedAccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedAccessToken")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS access_tokens (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
    token_prefix TEXT NOT NULL DEFAULT '', tenant TEXT NOT NULL DEFAULT 'default',
    role TEXT NOT NULL, groups_json TEXT NOT NULL DEFAULT '[]',
    source TEXT NOT NULL DEFAULT '',
    caller TEXT NOT NULL DEFAULT '', enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT '', created_by TEXT NOT NULL DEFAULT '',
    expires_at TEXT NOT NULL DEFAULT '', revoked_at TEXT NOT NULL DEFAULT '',
    last_used_at TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_access_tokens_hash ON access_tokens(token_hash);
"#;

/// 打开库时的建表/补列（缺表时直接创建；不破坏既有表）。
pub(crate) fn ensure_schema(conn: &Connection) -> Result<(), McpError> {
    conn.execute_batch(SCHEMA)
        .map_err(|e| McpError::store(e.to_string()))?;
    for column in [
        "token_prefix",
        "tenant",
        "source",
        "caller",
        "enabled",
        "created_at",
        "created_by",
        "expires_at",
        "revoked_at",
        "last_used_at",
    ] {
        crate::registry::ensure_column(conn, "access_tokens", column)?;
    }
    Ok(())
}

fn row_to_token(row: &Row) -> rusqlite::Result<AccessTokenRecord> {
    Ok(AccessTokenRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        token_hash: row.get(2)?,
        token_prefix: row.get(3)?,
        tenant: row.get(4)?,
        role: row.get(5)?,
        groups: decode_list(row.get(6)?, 6)?,
        source: row.get(7)?,
        caller: row.get(8)?,
        enabled: row.get::<_, i64>(9)? != 0,
        created_at: row.get(10)?,
        created_by: row.get(11)?,
        expires_at: row.get(12)?,
        revoked_at: row.get(13)?,
        last_used_at: row.get(14)?,
    })
}

/// 列表列可能是空串（补列时的默认值）→ 视为空集，而不是解码失败。
fn decode_list(raw: String, column: usize) -> rusqlite::Result<Vec<String>> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&raw).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "access token list json decode failed",
            )),
        )
    })
}

const COLUMNS: &str = "id, name, token_hash, token_prefix, tenant, role, groups_json, source, caller, enabled, created_at, created_by, expires_at, revoked_at, last_used_at";

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

/// 已持有 store 连接锁时的组引用计数（组删除门禁与单组查询共用）。
pub(crate) fn group_token_count_locked(conn: &Connection, name: &str) -> Result<i64, McpError> {
    let mut stmt = conn
        .prepare("SELECT groups_json FROM access_tokens WHERE revoked_at=''")
        .map_err(|e| McpError::store(e.to_string()))?;
    let mapped = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| McpError::store(e.to_string()))?;
    let mut count = 0;
    for row in mapped {
        let raw = row.map_err(|e| McpError::store(e.to_string()))?;
        let groups = decode_list(raw, 0).map_err(|e| McpError::store(e.to_string()))?;
        if groups.iter().any(|g| g == name) {
            count += 1;
        }
    }
    Ok(count)
}

/// 令牌 id：`tok_` + 16 位 hex（8 字节随机）；与明文 token 共用同一个随机源。
fn new_token_id() -> String {
    format!(
        "tok_{}",
        crate::secret::random_hex(8).expect("系统随机源不可用")
    )
}

fn display_prefix(token: &str) -> String {
    token.chars().take(12).collect()
}

fn encode_list(values: &[String]) -> Result<String, McpError> {
    serde_json::to_string(values).map_err(|e| McpError::store(format!("列表序列化失败: {e}")))
}

impl CapabilityStore {
    fn audit_required(&self, hint: &str) -> Result<(), McpError> {
        if self.audit_available() {
            return Ok(());
        }
        Err(McpError::new("MCP_AUDIT_ERROR", json!({"hint": hint})))
    }

    /// 创建令牌：生成明文/ID/哈希，落库后写 `admin_change`（载荷不含明文与 hash）。
    pub fn create_access_token(
        &self,
        new: &NewAccessToken,
        actor: &crate::entry::Actor,
    ) -> Result<IssuedAccessToken, McpError> {
        self.audit_required("审计未启用，令牌写入拒绝")?;
        new.validate()?;
        let token = format!(
            "{TOKEN_PLAINTEXT_PREFIX}{}",
            crate::secret::random_hex(32).expect("系统随机源不可用")
        );
        let hash = sha256_hex(&token);
        let prefix = display_prefix(&token);
        let created_at = now_iso();
        let groups_json = encode_list(&new.groups)?;
        let expires_at = new.expires_at.clone().unwrap_or_default();
        let record = self.audited_write(|tx| {
            let mut id = new_token_id();
            let mut stored = false;
            for _ in 0..5 {
                let result = tx.execute(
                    &format!(
                        "INSERT INTO access_tokens ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,1,?10,?11,?12,'','')"
                    ),
                    rusqlite::params![
                        id,
                        new.name.trim(),
                        hash,
                        prefix,
                        new.tenant,
                        new.role,
                        groups_json,
                        new.source,
                        new.caller,
                        created_at,
                        new.created_by,
                        expires_at
                    ],
                );
                match result {
                    Ok(_) => {
                        stored = true;
                        break;
                    }
                    // 主键碰撞（概率极低）重新生成 id；其余错误（含 token_hash 唯一冲突）上抛。
                    Err(rusqlite::Error::SqliteFailure(e, _))
                        if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                    {
                        let taken: i64 = tx
                            .query_row(
                                "SELECT COUNT(*) FROM access_tokens WHERE id=?",
                                [&id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        if taken > 0 {
                            id = new_token_id();
                            continue;
                        }
                        return Err(McpError::store(
                            "令牌哈希冲突：明文 token 已存在（拒绝复用）".to_string(),
                        ));
                    }
                    Err(e) => return Err(McpError::store(e.to_string())),
                }
            }
            if !stored {
                return Err(McpError::store("令牌 ID 生成冲突".to_string()));
            }
            let record = Self::access_token_on(tx, &id)?
                .ok_or_else(|| McpError::store("create_access_token 后记录缺失".to_string()))?;
            let change = AdminChange::new("token", &id, "token_create")
                .with_origin(actor.into_audit_origin())
                .with_data(json!({
                    "name": record.name,
                    "role": record.role,
                    "groups": record.groups,
                    "source": record.source,
                    "caller": record.caller,
                    "expires_at": null_if_empty(&record.expires_at),
                    "token_prefix": record.token_prefix
                }));
            Ok((record, Some(change)))
        })?;
        Ok(IssuedAccessToken { token, record })
    }

    /// 重新签发：保留 id/name/role/groups/builtin_tools/source/caller/expires_at，
    /// 只换明文/hash/前缀并清空 `last_used_at`。
    ///
    /// 明文不可回读，管理台只能通过这条路给同一记录换一把新钥匙（旧明文立即失效）。
    /// 仅 active 可重签：撤销/过期返回 409，且不改行、不写审计。
    pub fn reissue_access_token(
        &self,
        id: &str,
        actor: &crate::entry::Actor,
    ) -> Result<IssuedAccessToken, McpError> {
        self.audit_required("审计未启用，令牌重新签发拒绝")?;
        let token = format!(
            "{TOKEN_PLAINTEXT_PREFIX}{}",
            crate::secret::random_hex(32).expect("系统随机源不可用")
        );
        let hash = sha256_hex(&token);
        let prefix = display_prefix(&token);
        let record = self.audited_write(|tx| {
            let record = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::new("MCP_TOKEN_NOT_FOUND", json!({"token_id": id})))?;
            let status = record.status();
            if status != TOKEN_STATUS_ACTIVE {
                return Err(McpError::new(
                    "MCP_STATE_TRANSITION_INVALID",
                    json!({
                        "token_id": id,
                        "status": status,
                        "hint": "只有未撤销且未过期的令牌可以重新签发"
                    }),
                ));
            }
            // 条件更新挡住"检查后、更新前被并发撤销"的窗口。
            let changed = tx
                .execute(
                    "UPDATE access_tokens SET token_hash=?, token_prefix=?, enabled=1, last_used_at='' \
                     WHERE id=? AND revoked_at=''",
                    rusqlite::params![hash, prefix, id],
                )
                .map_err(|e| McpError::store(e.to_string()))?;
            if changed == 0 {
                return Err(McpError::new(
                    "MCP_STATE_TRANSITION_INVALID",
                    json!({"token_id": id, "hint": "令牌状态已变化，请刷新后重试"}),
                ));
            }
            let updated = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::store("reissue_access_token 后记录缺失".to_string()))?;
            let change = AdminChange::new("token", id, "token_reissue")
                .with_origin(actor.into_audit_origin())
                .with_data(json!({
                    "name": updated.name,
                    "role": updated.role,
                    "groups": updated.groups,
                    "source": updated.source,
                    "caller": updated.caller,
                    "expires_at": null_if_empty(&updated.expires_at),
                    "token_prefix": updated.token_prefix
                }));
            Ok((updated, Some(change)))
        })?;
        Ok(IssuedAccessToken { token, record })
    }

    /// 修改令牌的非凭据字段：`name` / `groups` / `expires_at`，只改明确给出的项。
    ///
    /// 组是唯一授权面，所以这是"改授权"的正规入口——不必重签换发新明文（旧明文继续可用）。
    /// 明文与哈希一律不动，`created_by` 保留原值；仅 active 可改，撤销/过期返回 409。
    /// 无真实变化时不写审计。
    pub fn update_access_token(
        &self,
        id: &str,
        name: Option<&str>,
        groups: Option<&[String]>,
        expires_at: Option<Option<String>>,
        actor: &crate::entry::Actor,
    ) -> Result<AccessTokenRecord, McpError> {
        self.audit_required("审计未启用，令牌修改拒绝")?;
        self.audited_write(|tx| {
            let before = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::new("MCP_TOKEN_NOT_FOUND", json!({"token_id": id})))?;
            let status = before.status();
            if status != TOKEN_STATUS_ACTIVE {
                return Err(McpError::new(
                    "MCP_STATE_TRANSITION_INVALID",
                    json!({
                        "token_id": id,
                        "status": status,
                        "hint": "只有未撤销且未过期的令牌可以修改"
                    }),
                ));
            }
            let name = match name {
                Some(name) => {
                    let name = name.trim();
                    let len = name.chars().count();
                    if len == 0 || len > TOKEN_FIELD_MAX {
                        return Err(McpError::new(
                            "MCP_VALIDATION_ERROR",
                            json!({"field": "name", "min": 1, "max": TOKEN_FIELD_MAX, "len": len}),
                        ));
                    }
                    Some(name.to_string())
                }
                None => None,
            };
            let groups = match groups {
                Some(groups) => {
                    if groups.is_empty() {
                        return Err(McpError::new(
                            "MCP_VALIDATION_ERROR",
                            json!({"field": "groups", "hint": "groups 不能为空"}),
                        ));
                    }
                    Some(groups.to_vec())
                }
                None => None,
            };
            let expires_at = match expires_at {
                None => None,
                Some(None) => Some(String::new()),
                Some(Some(raw)) => {
                    let raw = raw.trim().to_string();
                    if raw.is_empty() {
                        Some(String::new())
                    } else {
                        let Some(at) = parse_rfc3339(&raw) else {
                            return Err(McpError::new(
                                "MCP_VALIDATION_ERROR",
                                json!({"field": "expires_at", "hint": "必须是 RFC3339 时间", "value": raw}),
                            ));
                        };
                        if at <= Utc::now() {
                            return Err(McpError::new(
                                "MCP_VALIDATION_ERROR",
                                json!({"field": "expires_at", "hint": "过期时间必须晚于当前时间", "value": raw}),
                            ));
                        }
                        Some(raw)
                    }
                }
            };
            let after_name = name.as_deref().unwrap_or(&before.name);
            let after_groups = groups.as_ref().unwrap_or(&before.groups);
            let after_expires = expires_at.as_deref().unwrap_or(&before.expires_at);
            let before_value = json!({
                "name": before.name,
                "groups": before.groups,
                "expires_at": null_if_empty(&before.expires_at)
            });
            let after_value = json!({
                "name": after_name,
                "groups": after_groups,
                "expires_at": null_if_empty(after_expires)
            });
            let changes = crate::registry::field_changes(
                &before_value,
                &after_value,
                &["name", "groups", "expires_at"],
            );
            // 只写明确提交的列：并发 PATCH 各改各的字段时，后写者不会把前者的授权改回旧值。
            let mut assignments: Vec<&str> = Vec::new();
            let mut values: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(name) = &name {
                assignments.push("name=?");
                values.push(name.clone().into());
            }
            if let Some(groups) = &groups {
                assignments.push("groups_json=?");
                values.push(encode_list(groups)?.into());
            }
            if let Some(expires_at) = &expires_at {
                assignments.push("expires_at=?");
                values.push(expires_at.clone().into());
            }
            if !assignments.is_empty() {
                values.push(id.to_string().into());
                let sql = format!(
                    "UPDATE access_tokens SET {} WHERE id=? AND revoked_at=''",
                    assignments.join(", ")
                );
                let changed = tx
                    .execute(&sql, rusqlite::params_from_iter(values))
                    .map_err(|e| McpError::store(e.to_string()))?;
                if changed == 0 {
                    return Err(McpError::new(
                        "MCP_STATE_TRANSITION_INVALID",
                        json!({"token_id": id, "hint": "令牌状态已变化，请刷新后重试"}),
                    ));
                }
            }
            let updated = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::store("update_access_token 后记录缺失".to_string()))?;
            let change = if changes.is_empty() {
                None
            } else {
                Some(
                    AdminChange::new("token", id, "token_update")
                        .with_origin(actor.into_audit_origin())
                        .with_changes(changes)
                        .with_data(json!({
                            "name": updated.name,
                            "role": updated.role,
                            "groups": updated.groups,
                            "source": updated.source,
                            "caller": updated.caller,
                            "token_prefix": updated.token_prefix,
                            "expires_at": null_if_empty(&updated.expires_at)
                        })),
                )
            };
            Ok((updated, change))
        })
    }

    pub fn get_access_token(&self, id: &str) -> Result<Option<AccessTokenRecord>, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        Self::access_token_on(&conn, id)
    }

    /// 在调用方已持有的连接/事务上读令牌记录（供 `audited_write` 闭包内复用）。
    fn access_token_on(
        conn: &rusqlite::Connection,
        id: &str,
    ) -> Result<Option<AccessTokenRecord>, McpError> {
        let mut stmt = conn
            .prepare(&format!("SELECT {COLUMNS} FROM access_tokens WHERE id=?"))
            .map_err(|e| McpError::store(e.to_string()))?;
        let mut rows = stmt
            .query_map([id], row_to_token)
            .map_err(|e| McpError::store(e.to_string()))?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(|e| McpError::store(e.to_string()))?)),
            None => Ok(None),
        }
    }

    fn access_token_by_hash(&self, hash: &str) -> Result<Option<AccessTokenRecord>, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM access_tokens WHERE token_hash=?"
            ))
            .map_err(|e| McpError::store(e.to_string()))?;
        let mut rows = stmt
            .query_map([hash], row_to_token)
            .map_err(|e| McpError::store(e.to_string()))?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(|e| McpError::store(e.to_string()))?)),
            None => Ok(None),
        }
    }

    /// Bearer 鉴权：只接受 active（未撤销且未过期）；成功时刷新 `last_used_at`。
    ///
    /// 刷新失败只记日志：已认证请求不因"记录使用时间"失败而 500。
    pub fn authenticate_access_token(
        &self,
        presented: &str,
    ) -> Result<Option<AccessTokenRecord>, McpError> {
        if presented.is_empty() {
            return Ok(None);
        }
        let hash = sha256_hex(presented);
        let Some(mut record) = self.access_token_by_hash(&hash)? else {
            return Ok(None);
        };
        if !record.enabled || !record.revoked_at.is_empty() || record.is_expired_at(Utc::now()) {
            return Ok(None);
        }
        let used_at = now_iso();
        {
            let conn = self.db().lock().map_err(|_| McpError::lock())?;
            if let Err(e) = conn.execute(
                "UPDATE access_tokens SET last_used_at=? WHERE id=?",
                rusqlite::params![used_at, record.id],
            ) {
                tracing::warn!(token_id = %record.id, error = %e, "刷新 token last_used_at 失败");
            } else {
                record.last_used_at = used_at;
            }
        }
        Ok(Some(record))
    }

    /// 全量列表：`created_at` 倒序、等值时 id 升序（稳定分页顺序）。
    pub fn list_access_tokens(&self) -> Result<Vec<AccessTokenRecord>, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM access_tokens ORDER BY created_at DESC, id ASC"
            ))
            .map_err(|e| McpError::store(e.to_string()))?;
        let mapped = stmt
            .query_map([], row_to_token)
            .map_err(|e| McpError::store(e.to_string()))?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row.map_err(|e| McpError::store(e.to_string()))?);
        }
        Ok(out)
    }

    /// 撤销：只置 `enabled=0` + `revoked_at`，不删行；重复撤销 409 且不重复写审计。
    pub fn revoke_access_token(
        &self,
        id: &str,
        actor: &crate::entry::Actor,
    ) -> Result<AccessTokenRecord, McpError> {
        self.audit_required("审计未启用，令牌撤销拒绝")?;
        self.audited_write(|tx| {
            let record = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::new("MCP_TOKEN_NOT_FOUND", json!({"token_id": id})))?;
            if !record.revoked_at.is_empty() {
                return Err(McpError::new(
                    "MCP_TOKEN_ALREADY_REVOKED",
                    json!({"token_id": id, "revoked_at": record.revoked_at}),
                ));
            }
            let now = now_iso();
            let changed = tx
                .execute(
                    "UPDATE access_tokens SET enabled=0, revoked_at=? WHERE id=? AND revoked_at=''",
                    rusqlite::params![now, id],
                )
                .map_err(|e| McpError::store(e.to_string()))?;
            if changed == 0 {
                // 并发撤销：另一请求已置 revoked_at，按 409 处理（不重复写审计）。
                return Err(McpError::new(
                    "MCP_TOKEN_ALREADY_REVOKED",
                    json!({"token_id": id}),
                ));
            }
            let updated = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::store("revoke_access_token 后记录缺失".to_string()))?;
            let change = AdminChange::new("token", id, "token_revoke")
                .with_origin(actor.into_audit_origin())
                .with_data(json!({
                    "name": updated.name,
                    "role": updated.role,
                    "groups": updated.groups,
                    "source": updated.source,
                    "caller": updated.caller,
                    "token_prefix": updated.token_prefix,
                    "revoked_at": updated.revoked_at
                }));
            Ok((updated, Some(change)))
        })
    }

    /// 硬删除：只有 `revoked` / `expired` 可删；`active` 必须先撤销（409）。
    ///
    /// 撤销/过期记录没有治理价值，删除让组引用计数与列表自然回落。
    /// 审计先判可用性：没有审计就不删行（治理面不能出现"删除无痕迹"）。
    /// 快照只含描述字段，**绝不写明文或 hash**。
    pub fn delete_access_token(
        &self,
        id: &str,
        actor: &crate::entry::Actor,
    ) -> Result<AccessTokenRecord, McpError> {
        self.audit_required("审计未启用，令牌删除拒绝")?;
        self.audited_write(|tx| {
            let record = Self::access_token_on(tx, id)?
                .ok_or_else(|| McpError::new("MCP_TOKEN_NOT_FOUND", json!({"token_id": id})))?;
            let status = record.status();
            if status != TOKEN_STATUS_REVOKED && status != TOKEN_STATUS_EXPIRED {
                return Err(McpError::new(
                    "MCP_STATE_TRANSITION_INVALID",
                    json!({"token_id": id, "status": status, "hint": "先撤销令牌再删除"}),
                ));
            }
            let changed = tx
                .execute("DELETE FROM access_tokens WHERE id=?", [id])
                .map_err(|e| McpError::store(e.to_string()))?;
            if changed == 0 {
                return Err(McpError::new(
                    "MCP_TOKEN_NOT_FOUND",
                    json!({"token_id": id}),
                ));
            }
            let change = AdminChange::new("token", id, "token_delete")
                .with_origin(actor.into_audit_origin())
                .with_data(json!({
                    "name": record.name,
                    "role": record.role,
                    "groups": record.groups,
                    "source": record.source,
                    "caller": record.caller,
                    "token_prefix": record.token_prefix,
                    "status": status,
                    "created_at": record.created_at,
                    "expires_at": null_if_empty(&record.expires_at),
                    "revoked_at": null_if_empty(&record.revoked_at)
                }));
            Ok((record, Some(change)))
        })
    }

    /// 令牌总数（含已撤销）：启动引导据此判断"表是否为空"。
    pub fn access_token_total(&self) -> Result<i64, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        conn.query_row("SELECT COUNT(*) FROM access_tokens", [], |r| r.get(0))
            .map_err(|e| McpError::store(e.to_string()))
    }

    /// 未撤销令牌数（组删除门禁与 options 计数共用同一口径）。
    pub fn token_count(&self) -> Result<i64, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        conn.query_row(
            "SELECT COUNT(*) FROM access_tokens WHERE revoked_at=''",
            [],
            |r| r.get(0),
        )
        .map_err(|e| McpError::store(e.to_string()))
    }

    /// 每个组被多少个未撤销 token 引用（列表页避免逐组 N+1）。
    pub fn token_counts_by_group(&self) -> Result<HashMap<String, i64>, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        let mut stmt = conn
            .prepare("SELECT groups_json FROM access_tokens WHERE revoked_at=''")
            .map_err(|e| McpError::store(e.to_string()))?;
        let mapped = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| McpError::store(e.to_string()))?;
        let mut out: HashMap<String, i64> = HashMap::new();
        for row in mapped {
            let raw = row.map_err(|e| McpError::store(e.to_string()))?;
            for group in decode_list(raw, 0).map_err(|e| McpError::store(e.to_string()))? {
                *out.entry(group).or_insert(0) += 1;
            }
        }
        Ok(out)
    }

    /// `GET /admin/groups` 的 `token_count`：单组查询（管理面逐组展示）。
    pub fn group_token_count(&self, name: &str) -> Result<i64, McpError> {
        let conn = self.db().lock().map_err(|_| McpError::lock())?;
        group_token_count_locked(&conn, name)
    }

    /// 启动引导：`JUMCP_AGENT_TOKENS` 的静态 token 只在首次启动一次性导入。
    ///
    /// 用 `registry_meta` 标记"已做过导入"而不是看 `access_tokens` 是否为空：
    /// 管理员删光令牌后重启，不能再把已撤销的静态凭据复活成 bootstrap 记录。
    /// 已有令牌（比如手工建过）时同样落标记但不导入。导入的是同一明文的 sha256，
    /// 因此原静态 token 仍可继续使用。组取角色默认组。
    pub fn import_bootstrap_tokens(
        &self,
        principals: &[AgentPrincipal],
        policy: &TenantPolicy,
    ) -> Result<usize, McpError> {
        if principals.is_empty() {
            return Ok(0);
        }
        const MARKER: &str = "bootstrap_tokens_imported";
        let mut conn = self.db().lock().map_err(|_| McpError::lock())?;
        let tx = conn
            .transaction()
            .map_err(|e| McpError::store(e.to_string()))?;
        let marked: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM registry_meta WHERE key=?",
                [MARKER],
                |r| r.get(0),
            )
            .map_err(|e| McpError::store(e.to_string()))?;
        if marked > 0 {
            return Ok(0);
        }
        let existing: i64 = tx
            .query_row("SELECT COUNT(*) FROM access_tokens", [], |r| r.get(0))
            .map_err(|e| McpError::store(e.to_string()))?;
        let mut imported = 0usize;
        if existing == 0 {
            for principal in principals {
                let hash = sha256_hex(&principal.token);
                let groups = policy
                    .role(&principal.role)
                    .map(|def| def.default_groups.clone())
                    .unwrap_or_default();
                let mut stored = false;
                for _ in 0..5 {
                    let id = new_token_id();
                    let result = tx.execute(
                        &format!(
                            "INSERT INTO access_tokens ({COLUMNS}) VALUES (?1,?2,?3,?4,'default',?5,?6,'bootstrap',?7,1,?8,'env','','','')"
                        ),
                        rusqlite::params![
                            id,
                            BOOTSTRAP_TOKEN_NAME,
                            hash,
                            display_prefix(&principal.token),
                            principal.role,
                            encode_list(&groups)?,
                            principal.id,
                            now_iso()
                        ],
                    );
                    match result {
                        Ok(_) => {
                            stored = true;
                            break;
                        }
                        Err(rusqlite::Error::SqliteFailure(e, _))
                            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                        {
                            continue;
                        }
                        Err(e) => return Err(McpError::store(e.to_string())),
                    }
                }
                if stored {
                    imported += 1;
                } else {
                    return Err(McpError::store("引导令牌 ID 生成冲突".to_string()));
                }
            }
        }
        tx.execute(
            "INSERT INTO registry_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![MARKER, now_iso()],
        )
        .map_err(|e| McpError::store(e.to_string()))?;
        tx.commit().map_err(|e| McpError::store(e.to_string()))?;
        Ok(imported)
    }
}
