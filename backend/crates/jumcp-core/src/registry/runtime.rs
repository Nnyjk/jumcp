//! 运行期配置覆盖的持久化：存 `registry_meta.runtime_settings`（JSON），无记录即默认。
//!
//! 读路径不加缓存：管理台写入后下一次请求立即生效，多实例共用同一 SQLite 时天然同步。

use super::CapabilityStore;
use super::record::{AdminChange, field_changes};
use crate::audit::IntoAuditOrigin;
use crate::config::RuntimeSettings;
use crate::errors::McpError;
use rusqlite::OptionalExtension;
use serde_json::json;

const RUNTIME_SETTINGS_KEY: &str = "runtime_settings";
const SETTINGS_CHANGE_FIELDS: &[&str] = &[
    "resident_limit",
    "flatten_threshold",
    "budget_overflow",
    "tenant_budget_cap",
    "role_budgets",
];

impl CapabilityStore {
    /// 读取运行期覆盖；没有记录时返回默认值（全部回落 env / `policy.toml`）。
    pub fn runtime_settings(&self) -> Result<RuntimeSettings, McpError> {
        let conn = self.conn.lock().map_err(|_| McpError::lock())?;
        Self::runtime_settings_on(&conn)
    }

    fn runtime_settings_on(conn: &rusqlite::Connection) -> Result<RuntimeSettings, McpError> {
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM registry_meta WHERE key=?",
                [RUNTIME_SETTINGS_KEY],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| McpError::store(e.to_string()))?;
        match raw {
            Some(text) => serde_json::from_str(&text)
                .map_err(|e| McpError::store(format!("runtime_settings 解析失败: {e}"))),
            None => Ok(RuntimeSettings::default()),
        }
    }

    /// 全量替换运行期覆盖：空覆盖删除记录（恢复默认），与 `admin_change` 审计同事务。
    pub fn set_runtime_settings(
        &self,
        settings: &RuntimeSettings,
        actor: impl IntoAuditOrigin,
    ) -> Result<RuntimeSettings, McpError> {
        let origin = actor.into_audit_origin();
        self.audited_write(|tx| {
            let before = Self::runtime_settings_on(tx)?;
            if before == *settings {
                return Ok((before, None));
            }
            if settings.is_empty() {
                tx.execute(
                    "DELETE FROM registry_meta WHERE key=?",
                    [RUNTIME_SETTINGS_KEY],
                )
                .map_err(|e| McpError::store(e.to_string()))?;
            } else {
                let text = serde_json::to_string(settings)
                    .map_err(|e| McpError::store(format!("runtime_settings 序列化失败: {e}")))?;
                tx.execute(
                    "INSERT INTO registry_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    rusqlite::params![RUNTIME_SETTINGS_KEY, text],
                )
                .map_err(|e| McpError::store(e.to_string()))?;
            }
            let before_value = serde_json::to_value(&before).unwrap_or_default();
            let after_value = serde_json::to_value(settings).unwrap_or_default();
            let change = AdminChange::new("settings", "runtime", "settings_update")
                .with_origin(origin)
                .with_changes(field_changes(
                    &before_value,
                    &after_value,
                    SETTINGS_CHANGE_FIELDS,
                ))
                .with_data(json!({"settings": after_value}));
            Ok((settings.clone(), Some(change)))
        })
    }
}
