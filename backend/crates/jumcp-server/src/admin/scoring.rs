//! 定制化 tool 候选多维度价值评分：把审计流水归纳成"哪张表 / 哪个接口值得固化成定制 tool"。
//!
//! 纯函数：输入事实、当前时间戳与已固化覆盖态，输出排序后的候选及可解释分项，不读时钟也不碰
//! 审计库——口径因此能被固定样本逐条锁住，且 HTTP 管理面、后台静态审计与 MCP 内置工具共用
//! 同一份实现。
//!
//! 六维价值模型：
//!
//! | 维度 | 事实依据 | 目的 |
//! |---|---|---|
//! | `recurrence` | 跨自然日复现 + 时间衰减后的重复成功频次 | 抬升跨天稳定复现路径，压低一次性突发排查 |
//! | `refinement` | 10 分钟短段连续调参（单段封顶）+ 失败后收敛成功 | 量化“反复试错/调参”固化后省下的推理轮次 |
//! | `templateability` | SQL 主结构占比与变参多样性（擦除字面量指纹） | 区分“固定结构变参（高模板价值）”与“随机探索” |
//! | `cost` | 成功调用平均耗时与响应 token 规模 | 量化固化缓存（TTL）与约束整形的成本收益 |
//! | `breadth` | 多令牌访问同一对象（封顶） | 识别团队级公共需求 |
//! | `reliability_penalty` / `coverage_adjustment` | 未收敛失败扣分；已固化覆盖态降权或标绕过 | 淘汰走不通的对象，避免已正常复用的模板重复上榜 |

use crate::preflight::table_refs;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

/// 连续段的间隔上限（秒）：同令牌、同对象的相邻两跳超过它即断开成新的一段。
pub const SEGMENT_GAP_SECONDS: i64 = 600;

/// 连续段后半段的逐次加成步长与单段封顶。
///
/// 为什么要单段封顶：一次 15 跳的故障排查不该靠单次突发碾压跨多天稳定复用的常规查询。
pub const REFINE_STEP: f64 = 1.0;
pub const SEGMENT_REFINE_CAP: f64 = 6.0;

/// 同一连续段内“失败后最终收敛到成功”的试错收益（单次/单段/整候选上限）。
///
/// 先错后通说明 agent 在字段名、语法或过滤条件上走过弯路，固化成模板可直接消除这部分试错。
pub const CONVERGED_RETRY_BONUS: f64 = 1.5;
pub const SEGMENT_CONVERGED_CAP: f64 = 3.0;
pub const TOTAL_CONVERGED_CAP: f64 = 6.0;

/// 未收敛失败（段末失败或无后续成功的报错）的扣分：每次 -2.0。
pub const FAILURE_PENALTY: f64 = 2.0;

/// 跨天复现加分（每个额外活跃日 +2.5，封顶 10.0）与时间衰减半衰期（天）。
pub const MULTI_DAY_BONUS: f64 = 2.5;
pub const MULTI_DAY_CAP: f64 = 10.0;
pub const RECENCY_HALF_LIFE_DAYS: f64 = 7.0;
pub const REPEAT_CALL_BONUS: f64 = 0.6;
pub const REPEAT_CALL_CAP: f64 = 8.0;

/// 结构可模板化加分：同结构多变参（参数化模板）与同结构完全同参（纯缓存收益）。
pub const TEMPLATEABLE_PARAM_WEIGHT: f64 = 3.0;
pub const TEMPLATEABLE_VARIANT_STEP: f64 = 0.5;
pub const TEMPLATEABLE_VARIANT_CAP: usize = 4;
pub const TEMPLATEABLE_CACHE_WEIGHT: f64 = 2.0;
pub const AD_HOC_DIVERSE_PENALTY: f64 = 1.0;

/// 性能与响应体成本阈值与加分（单维上限 2.0，两项合计上限 4.0）。
pub const LATENCY_MEDIUM_MS: f64 = 500.0;
pub const LATENCY_HIGH_MS: f64 = 2000.0;
pub const TOKENS_MEDIUM: f64 = 800.0;
pub const TOKENS_HIGH: f64 = 2000.0;

/// 多令牌广度加分与封顶。
pub const MULTI_TOKEN_BONUS: f64 = 2.0;
pub const MULTI_TOKEN_CAP: f64 = 6.0;

/// 已固化覆盖态调整：草稿待发小幅降权，已发布但被绕过保留曝光，已发布且正常复用强降权。
pub const COVERAGE_DRAFT_ADJUST: f64 = -2.0;
pub const COVERAGE_BYPASSED_ADJUST: f64 = -1.0;
pub const COVERAGE_ACTIVE_ADJUST: f64 = -6.0;

/// 推荐分档阈值。
pub const HIGH_TIER_THRESHOLD: f64 = 10.0;
pub const MEDIUM_TIER_THRESHOLD: f64 = 4.5;

/// 聚合维度：决定 `subject` 的写法，也决定审计 agent 该如何落地成定制 tool。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    Sql,
    File,
    Http,
    /// 认不出对象名时的退路：上游工具本身（`list_databases` 这类无对象参数的工具）。
    Tool,
}

impl Family {
    /// 候选响应里的族名（`sql` / `file` / `http` / `tool`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::File => "file",
            Self::Http => "http",
            Self::Tool => "tool",
        }
    }
}

/// 固化推荐档位：供审计 agent 与管理台快速筛选优先级，无需手工解读绝对分数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateTier {
    High,
    Medium,
    Low,
}

impl CandidateTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

/// 已固化覆盖态：把上游原始调用与注册表模板及 `template_run` 串成闭环。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageStatus {
    /// 注册表中没有覆盖该对象的模板。
    Uncovered,
    /// 已有 `draft`/`review` 模板待发，优先审核发布而不是重复起草。
    DraftExists,
    /// 已有 `published` 模板，但窗口内模板调用远低于上游直调（可能搜不到或参数不匹配）。
    CoveredBypassed,
    /// 已有 `published` 模板且在窗口内被正常复用，无需继续推榜。
    CoveredActive,
}

impl CoverageStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Uncovered => "uncovered",
            Self::DraftExists => "draft_exists",
            Self::CoveredBypassed => "covered_bypassed",
            Self::CoveredActive => "covered_active",
        }
    }
}

/// 外部装配层传入的已有模板索引（按表名/对象归属汇总）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoverageInput {
    pub draft_templates: Vec<String>,
    pub published_templates: Vec<String>,
    pub published_calls: usize,
}

/// 候选中输出的覆盖态结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageReport {
    pub status: CoverageStatus,
    pub templates: Vec<String>,
    pub template_calls: usize,
}

impl Default for CoverageReport {
    fn default() -> Self {
        Self {
            status: CoverageStatus::Uncovered,
            templates: Vec::new(),
            template_calls: 0,
        }
    }
}

/// 各维度得分明细：让总分可逐项拆解与审计。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScoreBreakdown {
    pub recurrence: f64,
    pub refinement: f64,
    pub templateability: f64,
    pub cost: f64,
    pub breadth: f64,
    pub reliability_penalty: f64,
    pub coverage_adjustment: f64,
}

/// 一条调用事实：一次调用落在一个对象上的证据。
#[derive(Debug, Clone)]
pub struct CallFact {
    /// 调用方令牌：优先 `actor.token_id`，缺省用 `actor.id`。
    pub token: String,
    /// 聚合键：SQL 表名（含库前缀）/ 文件路径 / 接口 `host+path` / 上游工具名。
    pub subject: String,
    pub family: Family,
    pub upstream_id: String,
    pub upstream_tool: String,
    /// `outcome ∈ {ok, summary}`：其余取值一律按失败计。
    pub ok: bool,
    /// Unix 秒。
    pub ts: i64,
    /// 本次调用耗时（毫秒），缺失为 `None`。
    pub elapsed_ms: Option<i64>,
    /// 本次响应估算 token 数，缺失为 `None`。
    pub response_tokens: Option<i64>,
    /// 规范化查询结构指纹（SQL 族由 `preflight::sql_shape` 派生）；非 SQL 为 `None`。
    pub shape_hash: Option<String>,
    /// 入参规范化哈希，用于区分“同结构不同参数”与“完全同参重复”。
    pub args_hash: String,
}

/// 候选聚合键（与 `stats.rs` 共用）。
pub type CandidateKey = (Family, String, String, String);

/// 一条候选：保留兼容字段并带出多维得分、结构特征、信号标记与覆盖态。
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub subject: String,
    pub family: Family,
    pub upstream_id: String,
    pub upstream_tool: String,
    pub score: f64,
    pub tier: CandidateTier,
    /// 当前是否可直接进入 SQL 模板固化通道。
    pub actionable: bool,
    pub calls: usize,
    pub ok_calls: usize,
    /// 活跃自然日数（UTC 天去重）。
    pub active_days: usize,
    /// 最长连续段长度（同令牌、间隔在 `SEGMENT_GAP_SECONDS` 内）。
    pub longest_segment: usize,
    /// 落在连续段后半段、因此被逐次加权的调用数。
    pub refined_calls: usize,
    pub failures: usize,
    /// 同一连续段内先失败后成功收敛的次数。
    pub converged_retries: usize,
    pub distinct_tokens: usize,
    /// 主查询结构在成功调用中的占比（0..=1），无结构信息时为 `None`。
    pub dominant_shape_ratio: Option<f64>,
    /// 主查询结构对应的指纹哈希（供装配层回查代表性成功 SQL）。
    pub dominant_shape_hash: Option<String>,
    /// 主查询结构下出现过的不同入参组合数。
    pub distinct_variants: usize,
    pub avg_elapsed_ms: Option<f64>,
    pub avg_response_tokens: Option<f64>,
    pub breakdown: ScoreBreakdown,
    pub signals: Vec<String>,
    pub coverage: CoverageReport,
    /// 人类可读的加分/扣分理由，供审计 agent 直接引用。
    pub reasons: Vec<String>,
}

/// 一次调用的对象：SQL 按表逐条展开（JOIN 一拍多表），文件与接口各取键表里第一个非空值。
pub fn subjects(arguments: &Value) -> Vec<(Family, String)> {
    let Some(map) = arguments.as_object() else {
        return Vec::new();
    };
    let mut out: Vec<(Family, String)> = Vec::new();
    if let Some(sql) = crate::preflight::sql_argument(arguments) {
        for table in table_refs(sql) {
            out.push((Family::Sql, table));
        }
        return dedup(out);
    }
    if let Some(path) = first_string(map, FILE_ARGUMENT_KEYS) {
        out.push((Family::File, path.trim().replace('\\', "/")));
    }
    if let Some(subject) = first_string(map, URL_ARGUMENT_KEYS).and_then(url_subject) {
        out.push((Family::Http, subject));
    }
    dedup(out)
}

/// 权重字典：随候选响应一并回显，确保任意时刻都能解释总分来源。
pub fn weights_json() -> Value {
    json!({
        "segment_gap_seconds": SEGMENT_GAP_SECONDS,
        "refine_step": REFINE_STEP,
        "segment_refine_cap": SEGMENT_REFINE_CAP,
        "converged_retry_bonus": CONVERGED_RETRY_BONUS,
        "failure_penalty": FAILURE_PENALTY,
        "multi_day_bonus": MULTI_DAY_BONUS,
        "multi_day_cap": MULTI_DAY_CAP,
        "recency_half_life_days": RECENCY_HALF_LIFE_DAYS,
        "repeat_call_bonus": REPEAT_CALL_BONUS,
        "templateable_param_weight": TEMPLATEABLE_PARAM_WEIGHT,
        "templateable_cache_weight": TEMPLATEABLE_CACHE_WEIGHT,
        "multi_token_bonus": MULTI_TOKEN_BONUS,
        "multi_token_cap": MULTI_TOKEN_CAP,
        "coverage_draft_adjust": COVERAGE_DRAFT_ADJUST,
        "coverage_bypassed_adjust": COVERAGE_BYPASSED_ADJUST,
        "coverage_active_adjust": COVERAGE_ACTIVE_ADJUST,
        "high_tier_threshold": HIGH_TIER_THRESHOLD,
        "medium_tier_threshold": MEDIUM_TIER_THRESHOLD
    })
}

const FILE_ARGUMENT_KEYS: &[&str] = &[
    "path",
    "file",
    "filepath",
    "file_path",
    "filename",
    "file_name",
    "dir",
    "directory",
    "target_path",
    "source_path",
];

const URL_ARGUMENT_KEYS: &[&str] = &["url", "uri", "endpoint", "target_url", "webhook"];

fn first_string<'a>(map: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| map.get(*key).and_then(Value::as_str))
        .filter(|value| !value.trim().is_empty())
}

fn url_subject(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let rest = rest.find(['?', '#']).map_or(rest, |end| &rest[..end]);
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .trim();
    if host.is_empty() {
        return None;
    }
    Some(format!("{}{path}", host.to_ascii_lowercase()))
}

fn dedup(mut subjects: Vec<(Family, String)>) -> Vec<(Family, String)> {
    subjects.sort();
    subjects.dedup();
    subjects
}

/// 按多维价值分降序输出候选；净分 ≤ 0 或从未成功过的对象不出现在结果里。
pub fn score(
    facts: &[CallFact],
    now_ts: i64,
    coverage_map: &HashMap<CandidateKey, CoverageInput>,
) -> Vec<Candidate> {
    let mut groups: HashMap<(Family, &str, &str, &str), Vec<&CallFact>> = HashMap::new();
    for fact in facts {
        groups
            .entry((
                fact.family,
                fact.subject.as_str(),
                fact.upstream_id.as_str(),
                fact.upstream_tool.as_str(),
            ))
            .or_default()
            .push(fact);
    }

    let mut out: Vec<Candidate> = groups
        .into_iter()
        .filter_map(
            |((family, subject, upstream_id, upstream_tool), mut list)| {
                list.sort_by_key(|fact| fact.ts);
                let ok_facts: Vec<&CallFact> = list.iter().copied().filter(|f| f.ok).collect();
                let ok_calls = ok_facts.len();
                // 一次都没跑通的对象绝不推荐固化：先让业务或上游把路走通。
                if ok_calls == 0 {
                    return None;
                }
                let failures = list.len() - ok_calls;

                // 1. 跨天复现与时间衰减频次。
                let active_days: usize = ok_facts
                    .iter()
                    .map(|f| f.ts.div_euclid(86_400))
                    .collect::<HashSet<i64>>()
                    .len();
                let decayed_ok: f64 = ok_facts.iter().map(|f| recency_weight(now_ts, f.ts)).sum();
                let multi_day_pts = if active_days >= 2 {
                    ((active_days - 1) as f64 * MULTI_DAY_BONUS).min(MULTI_DAY_CAP)
                } else {
                    0.0
                };
                let repeat_pts = if ok_calls >= 2 {
                    (decayed_ok - 1.0).clamp(0.0, REPEAT_CALL_CAP) * REPEAT_CALL_BONUS
                } else {
                    0.0
                };
                let recurrence = multi_day_pts + repeat_pts;

                // 2. 连续调参 + 试错收敛 vs 未收敛失败惩罚。
                let mut by_token: HashMap<&str, Vec<&CallFact>> = HashMap::new();
                for fact in &list {
                    by_token.entry(fact.token.as_str()).or_default().push(fact);
                }
                let mut longest_segment = 0usize;
                let mut refined_calls = 0usize;
                let mut refine_pts = 0.0;
                let mut converged_retries = 0usize;
                let mut converged_pts = 0.0;
                let mut unconverged_failures = 0usize;
                for seq in by_token.values() {
                    for segment in split_segments(seq) {
                        let len = segment.len();
                        longest_segment = longest_segment.max(len);
                        let tail = len - len.div_ceil(2);
                        if tail > 0 {
                            let mut seg_refine = 0.0;
                            for step in 1..=tail {
                                seg_refine += REFINE_STEP * step as f64;
                            }
                            refine_pts += seg_refine.min(SEGMENT_REFINE_CAP);
                            refined_calls += tail;
                        }
                        // 段内存在成功收尾时，其之前的失败属于“探索试错并最终跑通”；
                        // 最后一次成功之后的失败属于“未收敛失败”。
                        if let Some(last_ok_pos) = segment.iter().rposition(|f| f.ok) {
                            let prior_fails =
                                segment[..last_ok_pos].iter().filter(|f| !f.ok).count();
                            let trailing_fails =
                                segment[last_ok_pos + 1..].iter().filter(|f| !f.ok).count();
                            converged_retries += prior_fails;
                            converged_pts += (prior_fails as f64 * CONVERGED_RETRY_BONUS)
                                .min(SEGMENT_CONVERGED_CAP);
                            unconverged_failures += trailing_fails;
                        } else {
                            unconverged_failures += segment.len();
                        }
                    }
                }
                converged_pts = converged_pts.min(TOTAL_CONVERGED_CAP);
                let refinement = refine_pts + converged_pts;
                let reliability_penalty = -(FAILURE_PENALTY * unconverged_failures as f64);

                // 3. 结构可模板化度（SQL 主结构占比与变参多样性）。
                let shape_stats = analyze_shapes(&ok_facts);
                let mut templateability = 0.0;
                let mut shape_signal: Option<&'static str> = None;
                if let Some(stats) = &shape_stats {
                    if stats.dominant_count >= 2 {
                        if stats.dominant_variants >= 2 {
                            let variant_bonus =
                                (stats.dominant_variants - 1).min(TEMPLATEABLE_VARIANT_CAP) as f64
                                    * TEMPLATEABLE_VARIANT_STEP;
                            templateability =
                                TEMPLATEABLE_PARAM_WEIGHT * stats.dominant_ratio + variant_bonus;
                            shape_signal = Some("parameterizable");
                        } else {
                            templateability = TEMPLATEABLE_CACHE_WEIGHT * stats.dominant_ratio;
                            shape_signal = Some("cacheable_repeat");
                        }
                    } else if ok_calls >= 3 && stats.dominant_ratio < 0.4 {
                        templateability = -AD_HOC_DIVERSE_PENALTY;
                        shape_signal = Some("ad_hoc_diverse");
                    }
                } else if ok_calls >= 2 {
                    // 非 SQL 族按入参多样性粗判：相同参数重复至少说明适合缓存/封装。
                    let unique_args: HashSet<&str> =
                        ok_facts.iter().map(|f| f.args_hash.as_str()).collect();
                    if unique_args.len() < ok_calls {
                        templateability = 1.0;
                        shape_signal = Some("cacheable_repeat");
                    }
                }

                // 4. 性能与响应体成本收益（至少复用 2 次成功才有固化节省收益）。
                let avg_elapsed_ms = mean_i64(ok_facts.iter().filter_map(|f| f.elapsed_ms));
                let avg_response_tokens =
                    mean_i64(ok_facts.iter().filter_map(|f| f.response_tokens));
                let mut cost = 0.0;
                if ok_calls >= 2 {
                    if let Some(ms) = avg_elapsed_ms {
                        if ms >= LATENCY_HIGH_MS {
                            cost += 2.0;
                        } else if ms >= LATENCY_MEDIUM_MS {
                            cost += 1.0;
                        }
                    }
                    if let Some(tok) = avg_response_tokens {
                        if tok >= TOKENS_HIGH {
                            cost += 2.0;
                        } else if tok >= TOKENS_MEDIUM {
                            cost += 1.0;
                        }
                    }
                }

                // 5. 多令牌广度加分。
                let tokens: BTreeSet<&str> = list.iter().map(|fact| fact.token.as_str()).collect();
                let breadth = multi_token_bonus(tokens.len());

                // 6. 已固化覆盖态反馈。
                let key = (
                    family,
                    subject.to_string(),
                    upstream_id.to_string(),
                    upstream_tool.to_string(),
                );
                let (coverage, coverage_adjustment) =
                    evaluate_coverage(coverage_map.get(&key), ok_calls);

                let points = recurrence
                    + refinement
                    + templateability
                    + cost
                    + breadth
                    + reliability_penalty
                    + coverage_adjustment;

                if points <= 0.0 {
                    return None;
                }

                let breakdown = ScoreBreakdown {
                    recurrence,
                    refinement,
                    templateability,
                    cost,
                    breadth,
                    reliability_penalty,
                    coverage_adjustment,
                };

                let actionable = family == Family::Sql;
                let tier = if points >= HIGH_TIER_THRESHOLD
                    && ok_calls >= 2
                    && coverage.status != CoverageStatus::CoveredActive
                {
                    CandidateTier::High
                } else if points >= MEDIUM_TIER_THRESHOLD {
                    CandidateTier::Medium
                } else {
                    CandidateTier::Low
                };

                let mut signals: Vec<String> = Vec::new();
                if active_days >= 2 {
                    signals.push("recurring".into());
                } else if longest_segment >= 3 {
                    signals.push("one_off_burst".into());
                }
                if let Some(sig) = shape_signal {
                    signals.push(sig.into());
                }
                if converged_retries > 0 {
                    signals.push("trial_and_error_converged".into());
                }
                if tokens.len() >= 2 {
                    signals.push("multi_token".into());
                }
                if avg_elapsed_ms.is_some_and(|ms| ms >= LATENCY_MEDIUM_MS) && ok_calls >= 2 {
                    signals.push("high_latency".into());
                }
                if avg_response_tokens.is_some_and(|t| t >= TOKENS_MEDIUM) && ok_calls >= 2 {
                    signals.push("high_token_cost".into());
                }
                if unconverged_failures > 0 && unconverged_failures * 2 >= list.len() {
                    signals.push("unconverged".into());
                }
                match coverage.status {
                    CoverageStatus::DraftExists => signals.push("draft_exists".into()),
                    CoverageStatus::CoveredBypassed => signals.push("covered_bypassed".into()),
                    CoverageStatus::CoveredActive => signals.push("covered_active".into()),
                    CoverageStatus::Uncovered => {}
                }
                if !actionable {
                    signals.push("non_sql_manual".into());
                }

                let reasons = build_reasons(
                    active_days,
                    ok_calls,
                    longest_segment,
                    refined_calls,
                    converged_retries,
                    unconverged_failures,
                    tokens.len(),
                    shape_stats.as_ref(),
                    shape_signal,
                    avg_elapsed_ms,
                    avg_response_tokens,
                    &breakdown,
                    &coverage,
                );

                Some(Candidate {
                    subject: subject.to_string(),
                    family,
                    upstream_id: upstream_id.to_string(),
                    upstream_tool: upstream_tool.to_string(),
                    score: points,
                    tier,
                    actionable,
                    calls: list.len(),
                    ok_calls,
                    active_days,
                    longest_segment,
                    refined_calls,
                    failures,
                    converged_retries,
                    distinct_tokens: tokens.len(),
                    dominant_shape_ratio: shape_stats.as_ref().map(|s| s.dominant_ratio),
                    dominant_shape_hash: shape_stats.as_ref().map(|s| s.dominant_hash.clone()),
                    distinct_variants: shape_stats.as_ref().map_or(0, |s| s.dominant_variants),
                    avg_elapsed_ms,
                    avg_response_tokens,
                    breakdown,
                    signals,
                    coverage,
                    reasons,
                })
            },
        )
        .collect();

    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.active_days.cmp(&a.active_days))
            .then_with(|| b.calls.cmp(&a.calls))
            .then_with(|| a.subject.cmp(&b.subject))
            .then_with(|| a.upstream_id.cmp(&b.upstream_id))
    });
    out
}

struct ShapeStats {
    dominant_hash: String,
    dominant_count: usize,
    dominant_ratio: f64,
    dominant_variants: usize,
}

fn analyze_shapes(ok_facts: &[&CallFact]) -> Option<ShapeStats> {
    let mut by_shape: HashMap<&str, (usize, HashSet<&str>)> = HashMap::new();
    let mut shaped_total = 0usize;
    for fact in ok_facts {
        let Some(hash) = fact.shape_hash.as_deref() else {
            continue;
        };
        shaped_total += 1;
        let entry = by_shape.entry(hash).or_insert_with(|| (0, HashSet::new()));
        entry.0 += 1;
        entry.1.insert(fact.args_hash.as_str());
    }
    if shaped_total == 0 {
        return None;
    }
    // 频次相同按 hash 字典序取稳定主结构，保证可复现。
    let (hash, (count, variants)) =
        by_shape
            .into_iter()
            .max_by(|(h1, (c1, v1)), (h2, (c2, v2))| {
                c1.cmp(c2)
                    .then_with(|| v1.len().cmp(&v2.len()))
                    .then_with(|| h2.cmp(h1))
            })?;
    Some(ShapeStats {
        dominant_hash: hash.to_string(),
        dominant_count: count,
        dominant_ratio: count as f64 / shaped_total as f64,
        dominant_variants: variants.len(),
    })
}

fn evaluate_coverage(input: Option<&CoverageInput>, ok_calls: usize) -> (CoverageReport, f64) {
    let Some(info) = input else {
        return (CoverageReport::default(), 0.0);
    };
    if !info.published_templates.is_empty() {
        let active = info.published_calls > 0 && info.published_calls * 2 >= ok_calls;
        if active {
            return (
                CoverageReport {
                    status: CoverageStatus::CoveredActive,
                    templates: info.published_templates.clone(),
                    template_calls: info.published_calls,
                },
                COVERAGE_ACTIVE_ADJUST,
            );
        }
        return (
            CoverageReport {
                status: CoverageStatus::CoveredBypassed,
                templates: info.published_templates.clone(),
                template_calls: info.published_calls,
            },
            COVERAGE_BYPASSED_ADJUST,
        );
    }
    if !info.draft_templates.is_empty() {
        return (
            CoverageReport {
                status: CoverageStatus::DraftExists,
                templates: info.draft_templates.clone(),
                template_calls: 0,
            },
            COVERAGE_DRAFT_ADJUST,
        );
    }
    (CoverageReport::default(), 0.0)
}

fn recency_weight(now_ts: i64, ts: i64) -> f64 {
    // 按整小时量化衰减：同小时内连续请求（如 MCP 与 HTTP 对照）得出完全一致的分数，
    // 不因跨秒抖动导致边界舍入漂移。
    let age_hours = ((now_ts - ts).max(0) / 3600) as f64;
    0.5f64
        .powf(age_hours / (RECENCY_HALF_LIFE_DAYS * 24.0))
        .clamp(0.25, 1.0)
}

fn mean_i64(iter: impl Iterator<Item = i64>) -> Option<f64> {
    let mut sum = 0i128;
    let mut count = 0usize;
    for value in iter {
        sum += i128::from(value);
        count += 1;
    }
    (count > 0).then(|| sum as f64 / count as f64)
}

fn multi_token_bonus(tokens: usize) -> f64 {
    if tokens <= 1 {
        return 0.0;
    }
    (MULTI_TOKEN_BONUS * (tokens - 1) as f64).min(MULTI_TOKEN_CAP)
}

fn split_segments<'a>(facts: &[&'a CallFact]) -> Vec<Vec<&'a CallFact>> {
    let mut out: Vec<Vec<&'a CallFact>> = Vec::new();
    let mut current: Vec<&'a CallFact> = Vec::new();
    for fact in facts {
        if let Some(prev) = current.last()
            && fact.ts - prev.ts > SEGMENT_GAP_SECONDS
        {
            out.push(std::mem::take(&mut current));
        }
        current.push(fact);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_reasons(
    active_days: usize,
    ok_calls: usize,
    longest_segment: usize,
    refined_calls: usize,
    converged_retries: usize,
    unconverged_failures: usize,
    distinct_tokens: usize,
    shape_stats: Option<&ShapeStats>,
    shape_signal: Option<&'static str>,
    avg_elapsed_ms: Option<f64>,
    avg_response_tokens: Option<f64>,
    breakdown: &ScoreBreakdown,
    coverage: &CoverageReport,
) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();
    if active_days >= 2 {
        reasons.push(format!(
            "跨 {active_days} 天持续复现（成功 {ok_calls} 次），复现维 +{:.1} 分",
            breakdown.recurrence
        ));
    } else if breakdown.recurrence > 0.0 {
        reasons.push(format!(
            "单日内重复成功 {ok_calls} 次，复现维 +{:.1} 分",
            breakdown.recurrence
        ));
    }
    if refined_calls > 0 {
        reasons.push(format!(
            "同一令牌在 {} 分钟窗口内连续调用 {longest_segment} 次（后半段 {refined_calls} 次加权）",
            SEGMENT_GAP_SECONDS / 60
        ));
    }
    if converged_retries > 0 {
        reasons.push(format!(
            "段内经历 {converged_retries} 次试错并最终成功收敛，固化可减少重复试错"
        ));
    }
    if let Some(stats) = shape_stats {
        match shape_signal {
            Some("parameterizable") => reasons.push(format!(
                "主 SQL 结构占比 {:.0}% 且出现 {} 组不同参数，适合参数化固化（+{:.1} 分）",
                stats.dominant_ratio * 100.0,
                stats.dominant_variants,
                breakdown.templateability
            )),
            Some("cacheable_repeat") => reasons.push(format!(
                "主 SQL 结构占比 {:.0}% 且参数高度一致，适合固化缓存（+{:.1} 分）",
                stats.dominant_ratio * 100.0,
                breakdown.templateability
            )),
            Some("ad_hoc_diverse") => reasons.push(format!(
                "SQL 结构发散（主结构仅占 {:.0}%），偏随机探索（{:.1} 分）",
                stats.dominant_ratio * 100.0,
                breakdown.templateability
            )),
            _ => {}
        }
    }
    if breakdown.cost > 0.0 {
        let mut parts: Vec<String> = Vec::new();
        if let Some(ms) = avg_elapsed_ms
            && ms >= LATENCY_MEDIUM_MS
        {
            parts.push(format!("平均耗时 {:.0}ms", ms));
        }
        if let Some(tok) = avg_response_tokens
            && tok >= TOKENS_MEDIUM
        {
            parts.push(format!("平均响应 {:.0} tokens", tok));
        }
        if !parts.is_empty() {
            reasons.push(format!(
                "{}，固化缓存与整形收益 +{:.1} 分",
                parts.join("、"),
                breakdown.cost
            ));
        }
    }
    if breakdown.breadth > 0.0 {
        reasons.push(format!(
            "{distinct_tokens} 个不同令牌访问同一对象，广度 +{:.1} 分",
            breakdown.breadth
        ));
    }
    if unconverged_failures > 0 {
        reasons.push(format!(
            "{unconverged_failures} 次未收敛调用失败，扣 {:.1} 分",
            -breakdown.reliability_penalty
        ));
    }
    match coverage.status {
        CoverageStatus::DraftExists => reasons.push(format!(
            "已有待发布模板（{}），建议优先审核发布（{:.1} 分）",
            coverage.templates.join(", "),
            breakdown.coverage_adjustment
        )),
        CoverageStatus::CoveredBypassed => reasons.push(format!(
            "已有已发布模板（{}）但窗口内仅调用 {} 次，存在绕过走上游（{:.1} 分）",
            coverage.templates.join(", "),
            coverage.template_calls,
            breakdown.coverage_adjustment
        )),
        CoverageStatus::CoveredActive => reasons.push(format!(
            "已被模板（{}）稳定覆盖（窗口内调用 {} 次），降权 {:.1} 分",
            coverage.templates.join(", "),
            coverage.template_calls,
            breakdown.coverage_adjustment
        )),
        CoverageStatus::Uncovered => {}
    }
    reasons
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_760_000_000;

    fn fact(subject: &str, token: &str, ts: i64, ok: bool) -> CallFact {
        CallFact {
            token: token.into(),
            subject: subject.into(),
            family: Family::Sql,
            upstream_id: "ch".into(),
            upstream_tool: "query".into(),
            ok,
            ts,
            elapsed_ms: Some(120),
            response_tokens: Some(200),
            shape_hash: Some("shape-1".into()),
            args_hash: format!("args-{ts}"),
        }
    }

    #[test]
    fn cross_day_recurring_parameterizable_outranks_one_off_burst() {
        // 跨 4 天每天 1 次、同结构不同参数：过去模型得 0 分，新模型应为 high tier。
        let recurring: Vec<CallFact> = [3, 2, 1, 0]
            .into_iter()
            .map(|d| fact("env.daily_kpi", "tok-a", NOW - d * 86_400, true))
            .collect();
        // 单日 4 次同参突发探索。
        let mut burst: Vec<CallFact> = [400, 340, 280, 220]
            .into_iter()
            .map(|sec| {
                let mut f = fact("env.adhoc_burst", "tok-a", NOW - sec, true);
                f.shape_hash = Some(format!("shape-{sec}"));
                f
            })
            .collect();
        let mut all = recurring;
        all.append(&mut burst);

        let ranked = score(&all, NOW, &HashMap::new());
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].subject, "env.daily_kpi");
        assert_eq!(ranked[0].tier, CandidateTier::High);
        assert!(ranked[0].signals.contains(&"recurring".to_string()));
        assert!(ranked[0].signals.contains(&"parameterizable".to_string()));
        assert!(ranked[1].signals.contains(&"one_off_burst".to_string()));
        assert!(ranked[1].signals.contains(&"ad_hoc_diverse".to_string()));
    }

    #[test]
    fn trial_and_error_convergence_rewards_while_unconverged_penalizes() {
        let facts = vec![
            // 先错 2 次后成功：试错收敛。
            fact("env.converged", "tok-a", NOW - 300, false),
            fact("env.converged", "tok-a", NOW - 240, false),
            fact("env.converged", "tok-a", NOW - 180, true),
            // 从未成功：直接过滤出局。
            fact("env.never_ok", "tok-a", NOW - 300, false),
            fact("env.never_ok", "tok-a", NOW - 240, false),
        ];
        let ranked = score(&facts, NOW, &HashMap::new());
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].subject, "env.converged");
        assert_eq!(ranked[0].converged_retries, 2);
        assert_eq!(ranked[0].breakdown.reliability_penalty, 0.0);
        assert!(
            ranked[0]
                .signals
                .contains(&"trial_and_error_converged".to_string())
        );
    }

    #[test]
    fn coverage_demotes_active_and_flags_bypassed() {
        let mut facts = Vec::new();
        for d in [2, 1, 0] {
            facts.push(fact("env.active_tpl", "tok-a", NOW - d * 86_400, true));
            facts.push(fact("env.bypassed_tpl", "tok-a", NOW - d * 86_400, true));
        }
        let mut coverage = HashMap::new();
        coverage.insert(
            (
                Family::Sql,
                "env.active_tpl".into(),
                "ch".into(),
                "query".into(),
            ),
            CoverageInput {
                draft_templates: vec![],
                published_templates: vec!["env.active_summary".into()],
                published_calls: 5,
            },
        );
        coverage.insert(
            (
                Family::Sql,
                "env.bypassed_tpl".into(),
                "ch".into(),
                "query".into(),
            ),
            CoverageInput {
                draft_templates: vec![],
                published_templates: vec!["env.bypassed_summary".into()],
                published_calls: 0,
            },
        );
        let ranked = score(&facts, NOW, &coverage);
        assert_eq!(ranked[0].subject, "env.bypassed_tpl");
        assert_eq!(ranked[0].coverage.status, CoverageStatus::CoveredBypassed);
        assert!(ranked[0].signals.contains(&"covered_bypassed".to_string()));
        assert_eq!(ranked[1].subject, "env.active_tpl");
        assert_eq!(ranked[1].coverage.status, CoverageStatus::CoveredActive);
        assert!(ranked[1].signals.contains(&"covered_active".to_string()));
        assert!(ranked[0].score > ranked[1].score);
    }
}
