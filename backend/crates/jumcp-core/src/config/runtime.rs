//! 管理台运行期配置覆盖：未设置（`None`）时回落到 env / `policy.toml` 默认值。
//!
//! 覆盖值持久化在 registry 的 `registry_meta.runtime_settings`，每次请求现查，
//! 写入后下一次请求即生效，无需重启。

use super::{MIN_BUDGET, TenantPolicy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeSettings {
    /// 常驻工具集 token 上限；`None` 回落 `JUMCP_MCP_RESIDENT_LIMIT`。
    pub resident_limit: Option<i64>,
    /// 平铺阈值；`None` 回落 `JUMCP_MCP_FLATTEN_THRESHOLD`。
    pub flatten_threshold: Option<i64>,
    /// 预算溢出策略 `fail|truncate`；`None` 回落 `JUMCP_MCP_BUDGET_OVERFLOW`。
    pub budget_overflow: Option<String>,
    /// 租户预算上限；`None` 回落 `policy.toml` 的 `tenant_budget_cap`。
    pub tenant_budget_cap: Option<i64>,
    /// 角色默认预算覆盖：角色 code → `default_budget`。
    pub role_budgets: BTreeMap<String, i64>,
}

impl RuntimeSettings {
    pub fn is_empty(&self) -> bool {
        self.resident_limit.is_none()
            && self.flatten_threshold.is_none()
            && self.budget_overflow.is_none()
            && self.tenant_budget_cap.is_none()
            && self.role_budgets.is_empty()
    }

    /// 与 `Settings::validate` 同一套下限/闭集/角色存在性约束。
    pub fn validate(&self, policy: &TenantPolicy) -> Result<(), String> {
        if let Some(v) = self.resident_limit
            && v < MIN_BUDGET
        {
            return Err(format!("resident_limit 不能低于预算下限 {MIN_BUDGET}: {v}"));
        }
        if let Some(v) = self.flatten_threshold
            && v < 0
        {
            return Err(format!("flatten_threshold 不能为负: {v}"));
        }
        if let Some(v) = &self.budget_overflow
            && !matches!(v.as_str(), "fail" | "truncate")
        {
            return Err(format!("budget_overflow 非法: {v}"));
        }
        if let Some(v) = self.tenant_budget_cap
            && v < MIN_BUDGET
        {
            return Err(format!(
                "tenant_budget_cap 不能低于预算下限 {MIN_BUDGET}: {v}"
            ));
        }
        for (role, v) in &self.role_budgets {
            if !policy.roles.contains_key(role) {
                return Err(format!("未知角色: {role}"));
            }
            if *v < MIN_BUDGET {
                return Err(format!(
                    "角色 {role} default_budget 不能低于预算下限 {MIN_BUDGET}: {v}"
                ));
            }
        }
        Ok(())
    }
}
