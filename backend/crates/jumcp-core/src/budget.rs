//! 预算模型：常驻 2000 / schema 12 个与 3000 tokens / 会话累计 2500，峰值 7500，默认 fail；
//! 单发结果截断见模板 `max_result_tokens`，不在本模块。
//! 为什么累计按会话：schema/result 常驻 transcript，按轮计会先破。

use crate::canonical::canonical_json;
use crate::errors::McpError;
use serde_json::{Value, json};
use std::collections::HashMap;

pub const RESIDENT_META_TOOLS: i64 = 400;
pub const RESIDENT_DISPATCHERS: i64 = 600;
pub const RESIDENT_GROUP_INDEX: i64 = 300;
pub const RESIDENT_OTHER: i64 = 400;
pub const RESIDENT_TOTAL_LIMIT: i64 = 2000;
pub const MAX_SCHEMA_COUNT: i64 = 12;
pub const MAX_SCHEMA_TOKENS: i64 = 3000;
pub const MAX_RESULT_CUMULATIVE: i64 = 2500;
pub const PEAK_LIMIT: i64 = RESIDENT_TOTAL_LIMIT + MAX_SCHEMA_TOKENS + MAX_RESULT_CUMULATIVE;
pub const MIN_VIABLE_BUDGET: i64 = 800;

/// token 估算唯一口径：canonical JSON UTF-8 字节数 / 4，至少 1。
pub fn estimate_tokens(payload: &Value) -> i64 {
    std::cmp::max(1, canonical_json(payload).len() as i64 / 4)
}

#[derive(Debug, Clone)]
pub struct BudgetCaps {
    pub resident_limit: i64,
    pub max_schema_count: i64,
    pub max_schema_tokens: i64,
    pub max_result_cumulative: i64,
    pub peak_limit: i64,
}
impl Default for BudgetCaps {
    fn default() -> Self {
        Self {
            resident_limit: RESIDENT_TOTAL_LIMIT,
            max_schema_count: MAX_SCHEMA_COUNT,
            max_schema_tokens: MAX_SCHEMA_TOKENS,
            max_result_cumulative: MAX_RESULT_CUMULATIVE,
            peak_limit: PEAK_LIMIT,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SessionLedger {
    pub schema_count: i64,
    pub schema_tokens: i64,
    pub result_tokens: i64,
}
impl SessionLedger {
    pub fn in_summary_mode(&self) -> bool {
        self.result_tokens >= MAX_RESULT_CUMULATIVE
    }
}

#[derive(Debug, Clone)]
pub struct BudgetCheckResult {
    pub allowed: bool,
    pub error_code: String,
    pub suggestions: Vec<String>,
    pub dropped_groups: Vec<String>,
    pub summary: bool,
    pub detail: Value,
}
impl BudgetCheckResult {
    fn ok(summary: bool) -> Self {
        Self {
            allowed: true,
            error_code: String::new(),
            suggestions: vec![],
            dropped_groups: vec![],
            summary,
            detail: json!({}),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowPolicy {
    Fail,
    Truncate,
}

pub struct BudgetLedger {
    caps: BudgetCaps,
    ledgers: HashMap<String, SessionLedger>,
}
impl BudgetLedger {
    pub fn new(caps: Option<BudgetCaps>) -> Self {
        Self {
            caps: caps.unwrap_or_default(),
            ledgers: HashMap::new(),
        }
    }
    fn ledger(&mut self, session_id: &str) -> &mut SessionLedger {
        self.ledgers.entry(session_id.to_string()).or_default()
    }
    pub fn reset(&mut self, session_id: &str) {
        self.ledgers.remove(session_id);
    }
    pub fn record_schema(&mut self, session_id: &str, token_cost: i64) {
        let l = self.ledger(session_id);
        l.schema_count += 1;
        l.schema_tokens += token_cost;
    }
    pub fn record_result(&mut self, session_id: &str, token_cost: i64) {
        self.ledger(session_id).result_tokens += token_cost;
    }
    pub fn peak(&self, session_id: &str, resident_tokens: i64) -> i64 {
        let l = self.ledgers.get(session_id);
        resident_tokens + l.map(|x| x.schema_tokens + x.result_tokens).unwrap_or(0)
    }
    pub fn check_schema(
        &mut self,
        session_id: &str,
        incoming_tokens: i64,
        budget: i64,
        policy: OverflowPolicy,
    ) -> BudgetCheckResult {
        let l = self.ledger(session_id).clone();
        // `budget` 是该会话生效的注入预算（角色/租户/客户端声明取小），进程常量只是天花板。
        let max_tokens = self.caps.max_schema_tokens.min(budget);
        let projected_count = l.schema_count + 1;
        let projected_tokens = l.schema_tokens + incoming_tokens;
        if projected_count > self.caps.max_schema_count || projected_tokens > max_tokens {
            let suggestions = vec![
                "缩小 X-MCP-Tool-Groups 或分页/摘要，不新增 schema 注入".to_string(),
                format!(
                    "当前 {} 个 schema/{} tokens 已达上限 {}/{}，可通过缩小 X-MCP-Tool-Groups 释放组索引预算",
                    l.schema_count, l.schema_tokens, MAX_SCHEMA_COUNT, max_tokens
                ),
            ];
            if policy == OverflowPolicy::Truncate {
                return BudgetCheckResult {
                    allowed: true,
                    error_code: String::new(),
                    suggestions: vec![
                        "truncate 已开启：返回 truncated 标记与 dropped_groups，不新增注入"
                            .to_string(),
                    ],
                    dropped_groups: vec![],
                    summary: l.in_summary_mode(),
                    detail: json!({"projected_count": projected_count, "projected_tokens": projected_tokens}),
                };
            }
            return BudgetCheckResult {
                allowed: false,
                error_code: "MCP_CONTEXT_BUDGET_EXHAUSTED".to_string(),
                suggestions,
                dropped_groups: vec![],
                summary: l.in_summary_mode(),
                detail: json!({"schema_count": l.schema_count, "schema_tokens": l.schema_tokens, "projected_count": projected_count, "projected_tokens": projected_tokens}),
            };
        }
        BudgetCheckResult::ok(l.in_summary_mode())
    }
    /// 结果记账后的预算状态：`summary` 决定下一次响应是否只回摘要。
    ///
    /// 只反映会话累计：请求侧没有"待注入结果 token"这类输入，单发截断由模板的
    /// `max_result_tokens`（默认 1500）在结果序列化层执行，不在预算判定里。
    pub fn summary_state(&mut self, session_id: &str) -> BudgetCheckResult {
        let l = self.ledger(session_id).clone();
        BudgetCheckResult {
            allowed: true,
            error_code: String::new(),
            suggestions: vec![],
            dropped_groups: vec![],
            summary: l.in_summary_mode(),
            detail: json!({"cumulative": l.result_tokens}),
        }
    }
    /// 超限默认返回 `MCP_BUDGET_EXCEEDED`；`truncate` 策略下标记 `truncated` 后放行。
    pub fn check_resident(
        &self,
        resident_tokens: i64,
        budget: i64,
        policy: OverflowPolicy,
    ) -> Result<BudgetCheckResult, McpError> {
        self.check_resident_with_limit(resident_tokens, budget, self.caps.resident_limit, policy)
    }

    /// 同 [`Self::check_resident`]，但常驻上限由调用方传入（管理台可运行期覆盖）。
    pub fn check_resident_with_limit(
        &self,
        resident_tokens: i64,
        budget: i64,
        resident_limit: i64,
        policy: OverflowPolicy,
    ) -> Result<BudgetCheckResult, McpError> {
        let limit = resident_limit.min(budget);
        if resident_tokens <= limit {
            return Ok(BudgetCheckResult::ok(false));
        }
        if policy == OverflowPolicy::Truncate {
            let mut r = BudgetCheckResult::ok(false);
            r.detail = json!({"truncated": true, "resident_tokens": resident_tokens});
            return Ok(r);
        }
        Err(McpError::new(
            "MCP_BUDGET_EXCEEDED",
            json!({"required": resident_tokens, "available": limit, "suggestions": ["减小 X-MCP-Tool-Groups 后重取 tools/list"]}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constants_match_spec() {
        assert_eq!(RESIDENT_TOTAL_LIMIT, 2000);
        assert_eq!(MAX_RESULT_CUMULATIVE, 2500);
        assert_eq!(MAX_SCHEMA_COUNT, 12);
        assert_eq!(PEAK_LIMIT, 7500);
    }
    #[test]
    fn estimate_at_least_one() {
        assert_eq!(estimate_tokens(&json!({})), 1);
    }
    #[test]
    fn resident_fail_vs_truncate() {
        let l = BudgetLedger::new(None);
        assert_eq!(
            l.check_resident(2500, RESIDENT_TOTAL_LIMIT, OverflowPolicy::Fail)
                .unwrap_err()
                .code,
            "MCP_BUDGET_EXCEEDED"
        );
        assert!(
            l.check_resident(2500, RESIDENT_TOTAL_LIMIT, OverflowPolicy::Truncate)
                .unwrap()
                .allowed
        );
    }
    /// 声明的会话预算低于进程常量时以声明为准：1600 的会话在 1700 tokens 处就得拒绝。
    #[test]
    fn declared_budget_clamps_limits() {
        let l = BudgetLedger::new(None);
        assert!(
            l.check_resident(RESIDENT_TOTAL_LIMIT, 1600, OverflowPolicy::Fail)
                .is_err()
        );
        assert!(l.check_resident(1500, 1600, OverflowPolicy::Fail).is_ok());
        let mut l = BudgetLedger::new(None);
        assert!(
            !l.check_schema("s", 1700, 1600, OverflowPolicy::Fail)
                .allowed
        );
        assert!(l.check_schema("s", 2, 1600, OverflowPolicy::Fail).allowed);
    }
    #[test]
    fn summary_mode_after_cumulative() {
        let mut l = BudgetLedger::new(None);
        l.record_result("s", 2500);
        assert!(l.summary_state("s").summary);
    }
}
