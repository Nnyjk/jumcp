use super::scoring::{CallFact, CandidateKey, CoverageInput, Family};
use super::*;

/// 统计窗口默认/上限（天）：越界夹紧而不是报错。
pub(crate) const STATS_DEFAULT_WINDOW_DAYS: i64 = 7;
pub(crate) const STATS_MAX_WINDOW_DAYS: i64 = 30;
/// 统计列表默认条数（上限与审计查询共用 `MAX_LIMIT`）。
pub(super) const STATS_DEFAULT_LIMIT: i64 = 200;
/// 单次审计扫描上限：任一事件类型命中该上限即把 `truncated` 置 true（窗口过大时如实标记，不静默）。
pub(super) const STATS_SCAN_LIMIT: i64 = 50_000;
/// `recent_tokens` 保留最近多少个非空 token 样本。
pub(super) const RECENT_TOKENS: usize = 20;
/// 单 id 明细的默认/上限窗口（天）：审计表只追加，明细必须带时间边界。
pub(super) const CALLS_DEFAULT_WINDOW_DAYS: i64 = 30;
pub(super) const CALLS_MAX_WINDOW_DAYS: i64 = 90;

/// 一条审计事件归一化成"一次能力调用"。
///
/// 能力 id 一律取 `payload.object_id`：`tool_call` 记工具名（常驻/维护/内置工具不维护名单，
/// 任何非空工具名都入台账），`template_run` 记模板 id。其它事件类型、缺 `object_id` 或
/// `object_id` 为空的行直接丢弃。`capability_search` / `capability_describe` 是独立事件类型，
/// 不算能力调用。
/// 能力统计与单 id 明细共用这一处解析，避免两个接口对同一批事件给出不同结论。
#[derive(Debug, Clone)]
pub(super) struct CallObservation {
    id: String,
    event_id: String,
    ts: String,
    session_id: String,
    event_type: String,
    object_type: String,
    actor: Value,
    outcome: String,
    tokens: Option<i64>,
    cache: Option<String>,
    elapsed_ms: Option<i64>,
    version: Option<i64>,
    error_code: Option<String>,
    error_message: Option<String>,
    arguments: Value,
    executed_script: Option<String>,
    bound_params: Value,
    /// 上游归属：只有上游工具调用才有，内置工具与模板调用都是 `None`。
    upstream_id: Option<String>,
    upstream_tool: Option<String>,
}

/// 调用对象 id：只读结构化载荷的 `object_id`（没有该字段的事件不参与台账/明细）。
pub(super) fn observation_id(env: &Envelope) -> Option<&str> {
    match env.event_type.as_str() {
        "template_run" | "tool_call" => env
            .payload
            .get("object_id")?
            .as_str()
            .filter(|id| !id.is_empty()),
        _ => None,
    }
}

pub(super) fn observation(env: &Envelope) -> Option<CallObservation> {
    if !matches!(env.event_type.as_str(), "tool_call" | "template_run") {
        return None;
    }
    let id = observation_id(env)?.to_string();
    let data = env
        .payload
        .get("data")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Some(CallObservation {
        id,
        event_id: env.event_id.clone(),
        ts: env.ts.clone(),
        session_id: env.session_id.clone(),
        event_type: env.event_type.clone(),
        object_type: env
            .payload
            .get("object_type")
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_string(),
        actor: env.actor.clone(),
        outcome: env
            .payload
            .get("outcome")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        tokens: data.get("tokens").and_then(|v| v.as_i64()),
        cache: data.get("cache").and_then(|v| v.as_str()).map(String::from),
        // 两个键的来源不同：模板/内置端点写 `elapsed_ms`，上游工具调用（`mcp/dispatch/upstream.rs`）
        // 写 `duration_ms`；只认前者会让上游耗时在台账里恒为 null。
        elapsed_ms: data
            .get("elapsed_ms")
            .or_else(|| data.get("duration_ms"))
            .and_then(|v| v.as_i64()),
        version: data.get("version").and_then(|v| v.as_i64()),
        error_code: env
            .payload
            .get("error_code")
            .and_then(|v| v.as_str())
            .map(String::from),
        error_message: env
            .payload
            .get("error_message")
            .and_then(|v| v.as_str())
            .map(String::from),
        arguments: data.get("arguments").cloned().unwrap_or(Value::Null),
        executed_script: data
            .get("executed_script")
            .and_then(|v| v.as_str())
            .map(String::from),
        bound_params: data.get("bound_params").cloned().unwrap_or(Value::Null),
        upstream_id: data
            .get("upstream_id")
            .and_then(Value::as_str)
            .map(String::from),
        upstream_tool: data
            .get("upstream_tool")
            .and_then(Value::as_str)
            .map(String::from),
    })
}

/// 窗口内按事件类型扫描（单次上限 `STATS_SCAN_LIMIT`）；返回 (观测, 是否命中扫描上限)。
///
/// `surface_not: "admin"` 是统计口径的核心：管理台的每次页面操作都会产生审计事件
/// （`/admin/tools/stats` 自己就写 `policy_decision`/`admin_change`），把它们算进
/// "工具调用排行"等于让看板给自己刷量。审计**查询**接口不受影响，平台面事件照旧可查。
pub(super) fn scan_in_window(
    log: &AuditLog,
    event_type: &str,
    ts_after: &str,
) -> Result<(Vec<CallObservation>, bool), McpError> {
    let filter = json!({"event_type": event_type, "ts_after": ts_after, "surface_not": "admin"});
    let (rows, _total) = log.query_page(Some(&filter), STATS_SCAN_LIMIT, 0, Order::Asc)?;
    let truncated = rows.len() as i64 >= STATS_SCAN_LIMIT;
    Ok((rows.iter().filter_map(observation).collect(), truncated))
}

/// 单个 id 的明细扫描：按事件类型 + `object_id` 在 SQL 层过滤。
///
/// 为什么带时间窗：审计表只追加，不带边界的明细查询会随运行时间线性变慢。
/// 过滤下推到 `payload.object_id` 后不需要全表翻页、也不逐页算 `COUNT(*)`；
/// 返回 `Envelope` 而非投影：明细要原样回放入参/脚本，投影会丢掉 payload 其余内容。
pub(super) fn scan_by_id(
    log: &AuditLog,
    event_type: &str,
    id: &str,
    ts_after: &str,
) -> Result<Vec<Envelope>, McpError> {
    // 与 `scan_in_window` 同一口径：平台面事件不计入工具调用明细/排名。
    let filter = json!({
        "event_type": event_type,
        "object_id": id,
        "ts_after": ts_after,
        "surface_not": "admin"
    });
    let rows = log.query(Some(&filter))?;
    Ok(rows
        .into_iter()
        .filter(|env| observation_id(env) == Some(id))
        .collect())
}

/// 统计台账里一行的元信息（注册表行、builtin 与"只在审计里出现过"的 id 共用）。
pub(super) struct ToolMeta {
    kind: String,
    group: String,
    /// 分类标签（`basic|analysis|admin|custom`）：统计台账与发现面同一映射。
    category: String,
    lifecycle_status: String,
    risk: Option<String>,
    discoverable: Option<bool>,
    callable: Option<bool>,
    version: Option<i64>,
    last_changed_at: Option<String>,
    source: String,
}

/// 统计口径的对象全集：全部 builtin（含 `admin_*`）与注册表全部行。
///
/// 只出现在审计里的 id 不在这里补——`tool_stats` 聚合时另加一行 `kind=unknown`，
/// 因为全集的来源不同（代码常量 vs 审计事实）。
pub(super) fn tool_universe(
    store: &CapabilityStore,
) -> Result<HashMap<String, ToolMeta>, McpError> {
    let mut out: HashMap<String, ToolMeta> = HashMap::new();
    // builtin 定义只在代码里：分组沿用发现面的同一份常量（常驻="basic"，维护="admin"）。
    for id in BUILTIN_CAPABILITY_IDS {
        let group = if ADMIN_CAPABILITY_IDS.contains(id) {
            crate::discovery::ADMIN_GROUP
        } else {
            crate::discovery::BASIC_GROUP
        };
        out.insert(
            (*id).to_string(),
            ToolMeta {
                kind: "tool".into(),
                group: group.into(),
                lifecycle_status: "published".into(),
                category: crate::mcp::builtin_category(id).to_string(),
                risk: Some("read".into()),
                discoverable: Some(true),
                callable: Some(true),
                version: None,
                last_changed_at: None,
                source: "builtin".into(),
            },
        );
    }
    // 注册表行不能影子覆盖 builtin（store 本身也拒写 builtin id）。
    for rec in store.all()? {
        out.entry(rec.capability_id).or_insert(ToolMeta {
            kind: rec.kind,
            group: rec.group,
            category: crate::catalog::CATEGORY_ANALYSIS.to_string(),
            lifecycle_status: rec.status,
            risk: Some(rec.risk),
            discoverable: Some(rec.discoverable),
            callable: Some(rec.callable),
            version: Some(rec.version),
            last_changed_at: (!rec.updated_at.is_empty()).then_some(rec.updated_at),
            source: "managed".into(),
        });
    }
    Ok(out)
}

#[derive(Default)]
pub(super) struct ToolAggregate {
    calls: i64,
    success: i64,
    failure: i64,
    cache_hits: i64,
    retries: i64,
    /// 非空 tokens 样本，按时间升序。
    tokens: Vec<i64>,
    last_call_at: Option<String>,
    last_outcome: Option<String>,
}

/// 单个能力的聚合口径（契约，测试锁定）：
/// - success = outcome ∈ {ok, summary}；failure = outcome ∈ {error, unknown, budget_rejected}；
///   其余 outcome 只计入 calls，不臆造成成功或失败。
/// - retries：按 `(session_id, id)` 分组（组内按时间升序），某次 outcome ∈ {error, unknown}
///   **且该会话内存在紧邻的下一次调用**时计 1（失败后确实在同一轮里又试了一次）；
///   其它会话的调用不得吞掉这个判定（`list` 是全局时间序，必须先分组）。
/// - tokens：按时间升序收集；`recent_tokens` 取最后 `RECENT_TOKENS` 个（保持时间升序）。
pub(super) fn aggregate(list: &[CallObservation]) -> ToolAggregate {
    let mut agg = ToolAggregate {
        calls: list.len() as i64,
        ..Default::default()
    };
    for o in list {
        match o.outcome.as_str() {
            "ok" | "summary" => agg.success += 1,
            "error" | "unknown" | "budget_rejected" => agg.failure += 1,
            _ => {}
        }
    }
    agg.cache_hits = list
        .iter()
        .filter(|o| o.cache.as_deref() == Some("hit"))
        .count() as i64;
    agg.tokens = list.iter().filter_map(|o| o.tokens).collect();
    agg.last_call_at = list.last().map(|o| o.ts.clone());
    agg.last_outcome = list.last().map(|o| o.outcome.clone());
    // 重试必须按 `(session_id, id)` 分组后判：`list` 是全局按 ts 排序的，其它会话的调用
    // 会插在两次尝试之间；只有组内（已按时间升序）紧邻的下一次才算"同一轮内的再次尝试"。
    let mut by_session: HashMap<&str, Vec<&CallObservation>> = HashMap::new();
    for o in list {
        by_session.entry(o.session_id.as_str()).or_default().push(o);
    }
    agg.retries = by_session
        .values()
        .map(|seq| {
            seq.windows(2)
                .filter(|w| matches!(w[0].outcome.as_str(), "error" | "unknown"))
                .count() as i64
        })
        .sum();
    agg
}

pub(super) fn round_to(value: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

/// 最近秩法：rank = ceil(0.95 * n)，取第 rank 小（1-based）。样本非空。
///
/// `samples` 是按时间收集的，取分位数前必须复制并升序排序；直接按原序取位会得到
/// “第几次调用”的 token 数而不是分位数。
pub(super) fn percentile95(samples: &[i64]) -> i64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let rank = (95 * n).div_ceil(100);
    sorted[rank.saturating_sub(1).min(n - 1)]
}

pub(super) fn health_of(calls: i64, success: i64) -> &'static str {
    if calls == 0 {
        return "unknown";
    }
    let rate = success as f64 / calls as f64;
    if rate >= 0.95 {
        "ok"
    } else if rate >= 0.80 {
        "degraded"
    } else {
        "failing"
    }
}

pub(super) fn null_or<T: Into<Value>>(value: Option<T>) -> Value {
    value.map_or(Value::Null, |v| v.into())
}

pub(super) fn tool_stats_item(id: &str, meta: &ToolMeta, list: &[CallObservation]) -> Value {
    let agg = aggregate(list);
    let calls = agg.calls;
    let success_rate = if calls == 0 {
        Value::Null
    } else {
        json!(round_to(agg.success as f64 / calls as f64, 4))
    };
    // 命中率只对模板有意义：非 template 或窗口内无调用时给 null（不是 0）。
    let hit_rate = if meta.kind == "template" && calls > 0 {
        json!(round_to(agg.cache_hits as f64 / calls as f64, 4))
    } else {
        Value::Null
    };
    let recent_tokens: Vec<i64> = agg
        .tokens
        .iter()
        .rev()
        .take(RECENT_TOKENS)
        .rev()
        .copied()
        .collect();
    json!({
        "id": id,
        "kind": meta.kind,
        "group": meta.group,
        "category": meta.category,
        "lifecycle_status": meta.lifecycle_status,
        "risk": null_or(meta.risk.clone()),
        "discoverable": null_or(meta.discoverable),
        "callable": null_or(meta.callable),
        "version": null_or(meta.version),
        "last_changed_at": null_or(meta.last_changed_at.clone()),
        "source": meta.source,
        "health": health_of(calls, agg.success),
        "calls": calls,
        "success": agg.success,
        "failure": agg.failure,
        "success_rate": success_rate,
        "cache_hits": agg.cache_hits,
        "hit_rate": hit_rate,
        "retries": agg.retries,
        "avg_response_tokens": if agg.tokens.is_empty() {
            Value::Null
        } else {
            json!(round_to(agg.tokens.iter().sum::<i64>() as f64 / agg.tokens.len() as f64, 1))
        },
        "p95_response_tokens": if agg.tokens.is_empty() {
            Value::Null
        } else {
            json!(percentile95(&agg.tokens))
        },
        "max_response_tokens": null_or(agg.tokens.iter().max().copied()),
        "last_call_at": null_or(agg.last_call_at),
        "last_outcome": null_or(agg.last_outcome),
        "recent_tokens": recent_tokens,
    })
}

pub(super) async fn tool_stats(
    State(state): State<AdminState>,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let actor = admin_actor("");
    let mut window_days = STATS_DEFAULT_WINDOW_DAYS;
    let mut limit = STATS_DEFAULT_LIMIT;
    for (key, value) in raw {
        match key.as_str() {
            "window_days" => {
                window_days =
                    parse_page_param(&state, &actor, "admin/tools/stats", "window_days", &value)?;
            }
            "limit" => {
                limit = parse_page_param(&state, &actor, "admin/tools/stats", "limit", &value)?;
            }
            _ => {
                let e = McpError::new(
                    "MCP_FILTER_UNSUPPORTED",
                    json!({"filter": key, "supported": ["window_days", "limit"]}),
                );
                return Err(reject(
                    &state,
                    &actor,
                    e,
                    json!({"surface": "admin/tools/stats", "filter": key}),
                ));
            }
        }
    }
    let window_days = window_days.clamp(1, STATS_MAX_WINDOW_DAYS);
    let limit = limit.clamp(1, MAX_LIMIT);
    let to = Utc::now();
    let from = to - chrono::Duration::days(window_days);
    let from_iso = from.to_rfc3339();
    let to_iso = to.to_rfc3339();

    let Some(log) = state.service.audit.clone() else {
        return Err(ApiError(McpError::new(
            "MCP_AUDIT_ERROR",
            json!({"hint": "审计未启用"}),
        )));
    };
    let mut truncated = false;
    let mut observations: Vec<CallObservation> = Vec::new();
    for event_type in ["tool_call", "template_run"] {
        let (mut rows, cut) = scan_in_window(&log, event_type, &from_iso)
            .map_err(|e| reject(&state, &actor, e, json!({"surface": "admin/tools/stats"})))?;
        truncated |= cut;
        observations.append(&mut rows);
    }
    // 时间升序；等 ts 时保持扫描顺序（rowid 顺序 = 审计写入顺序）。
    observations.sort_by(|a, b| a.ts.cmp(&b.ts));

    let mut universe = tool_universe(&state.store)
        .map_err(|e| reject(&state, &actor, e, json!({"surface": "admin/tools/stats"})))?;
    let mut by_id: HashMap<String, Vec<CallObservation>> = HashMap::new();
    for o in observations {
        by_id.entry(o.id.clone()).or_default().push(o);
    }
    // 不在注册表也不在 builtin 里的 id 也要出现一行（审计里确实被调用过）。
    for id in by_id.keys() {
        universe.entry(id.clone()).or_insert(ToolMeta {
            kind: "unknown".into(),
            group: String::new(),
            category: crate::catalog::CATEGORY_CUSTOM.to_string(),
            lifecycle_status: "unknown".into(),
            risk: None,
            discoverable: None,
            callable: None,
            version: None,
            last_changed_at: None,
            source: "managed".into(),
        });
    }

    let mut rows: Vec<(i64, String, Value)> = universe
        .iter()
        .map(|(id, meta)| {
            let list = by_id.get(id).map_or(&[][..], |v| v.as_slice());
            let item = tool_stats_item(id, meta, list);
            let calls = item["calls"].as_i64().unwrap_or_default();
            (calls, id.clone(), item)
        })
        .collect();
    // 契约排序：calls 降序、其次 id 升序；超过 limit 即截断并置 truncated。
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    if rows.len() > limit as usize {
        truncated = true;
    }
    let tools: Vec<Value> = rows
        .into_iter()
        .take(limit as usize)
        .map(|(_, _, item)| item)
        .collect();

    Ok(Json(json!({
        "window": {"days": window_days, "from": from_iso, "to": to_iso},
        "truncated": truncated,
        "tools": tools
    })))
}

/// 候选证据索引：与事实抽取同一趟完成，只为最终入选的候选复制原文，避免整窗克隆。
struct FactEvidenceIndex {
    latest: HashMap<CandidateKey, usize>,
    latest_ok: HashMap<CandidateKey, usize>,
    latest_ok_by_shape: HashMap<(CandidateKey, String), (usize, String)>,
}

/// 一次调用事实化：缺上游归属的事件跳过，同一次调用命中多张表则逐表各记一条。
///
/// 为什么不给缺 `upstream_id`/`upstream_tool` 的事件补默认值：`tool_call` 里同时有内置工具
/// 与模板（两者都没有上游），编一个上游出来会让候选表出现不存在的接口，审计 agent 照着提
/// 定制 tool 会直接落空。JOIN 一拍多表时逐表记录是对的——同一次查询对每张表都是证据。
fn call_facts(list: &[CallObservation]) -> (Vec<CallFact>, FactEvidenceIndex) {
    let mut out: Vec<CallFact> = Vec::new();
    let mut latest: HashMap<CandidateKey, usize> = HashMap::new();
    let mut latest_ok: HashMap<CandidateKey, usize> = HashMap::new();
    let mut latest_ok_by_shape: HashMap<(CandidateKey, String), (usize, String)> = HashMap::new();

    for (index, o) in list.iter().enumerate() {
        let (Some(upstream_id), Some(upstream_tool)) = (&o.upstream_id, &o.upstream_tool) else {
            continue;
        };
        let Some(token) = o
            .actor
            .get("token_id")
            .and_then(Value::as_str)
            .or_else(|| o.actor.get("id").and_then(Value::as_str))
            .filter(|token| !token.is_empty())
        else {
            continue;
        };
        let Ok(ts) = chrono::DateTime::parse_from_rfc3339(&o.ts) else {
            continue;
        };
        let ok = matches!(o.outcome.as_str(), "ok" | "summary");
        let mut subjects = super::scoring::subjects(&o.arguments);
        if subjects.is_empty() {
            subjects.push((Family::Tool, format!("{upstream_id}/{upstream_tool}")));
        }
        let sql_shape = crate::preflight::sql_argument(&o.arguments)
            .map(crate::preflight::sql_shape)
            .filter(|s| !s.is_empty());
        let shape_hash = sql_shape
            .as_deref()
            .map(|s| jumcp_core::canonical::sha256_hex(s)[..16].to_string());
        let args_hash =
            jumcp_core::canonical::sha256_hex(&jumcp_core::canonical::canonical_json(&o.arguments))
                [..16]
                .to_string();

        for (family, subject) in subjects {
            let key: CandidateKey = (
                family,
                subject.clone(),
                upstream_id.clone(),
                upstream_tool.clone(),
            );
            // 观测按时间升序扫描，后写覆盖前写即得最近一次；失败调用同样保留。
            latest.insert(key.clone(), index);
            let item_shape_hash = if family == Family::Sql {
                shape_hash.clone()
            } else {
                None
            };
            if ok {
                latest_ok.insert(key.clone(), index);
                if let (Some(h), Some(shape_text)) = (&item_shape_hash, &sql_shape) {
                    latest_ok_by_shape.insert((key, h.clone()), (index, shape_text.clone()));
                }
            }
            out.push(CallFact {
                token: token.to_string(),
                subject,
                family,
                upstream_id: upstream_id.clone(),
                upstream_tool: upstream_tool.clone(),
                ok,
                ts: ts.timestamp(),
                elapsed_ms: o.elapsed_ms,
                response_tokens: o.tokens,
                shape_hash: item_shape_hash,
                args_hash: args_hash.clone(),
            });
        }
    }
    (
        out,
        FactEvidenceIndex {
            latest,
            latest_ok,
            latest_ok_by_shape,
        },
    )
}

/// 对照注册表模板与窗口内 `template_run` 次数，构建各候选对象的已固化覆盖映射。
fn build_coverage_map(
    store: Option<&CapabilityStore>,
    log: &AuditLog,
    from_iso: &str,
) -> Result<(HashMap<CandidateKey, CoverageInput>, bool), McpError> {
    let Some(store) = store else {
        return Ok((HashMap::new(), false));
    };
    let records = store.all()?;
    let templates: Vec<&CapabilityRecord> = records
        .iter()
        .filter(|r| r.kind == "template" && r.status != "deprecated")
        .collect();
    if templates.is_empty() {
        return Ok((HashMap::new(), false));
    }
    let (template_runs, truncated) = scan_in_window(log, "template_run", from_iso)?;
    let mut calls_by_template: HashMap<String, usize> = HashMap::new();
    for obs in template_runs {
        if matches!(obs.outcome.as_str(), "ok" | "summary") {
            *calls_by_template.entry(obs.id).or_default() += 1;
        }
    }

    let mut out: HashMap<CandidateKey, CoverageInput> = HashMap::new();
    for rec in templates {
        let def_root = rec.definition.get("template").unwrap_or(&rec.definition);
        let Some(target) = def_root.get("target") else {
            continue;
        };
        let (Some(upstream), Some(tool)) = (
            target.get("upstream").and_then(Value::as_str),
            target.get("tool").and_then(Value::as_str),
        ) else {
            continue;
        };
        let mut tables: HashSet<String> = HashSet::new();
        if let Some(sql) = def_root.get("sql").and_then(Value::as_str) {
            tables.extend(crate::preflight::table_refs(sql));
        }
        if let Some(variants) = def_root.get("variants").and_then(Value::as_array) {
            for v in variants {
                if let Some(sql) = v.get("sql").and_then(Value::as_str) {
                    tables.extend(crate::preflight::table_refs(sql));
                }
            }
        }
        let tpl_calls = calls_by_template
            .get(&rec.capability_id)
            .copied()
            .unwrap_or(0);
        for table in tables {
            let key = (Family::Sql, table, upstream.to_string(), tool.to_string());
            let entry = out.entry(key).or_default();
            if rec.status == "published" {
                if !entry.published_templates.contains(&rec.capability_id) {
                    entry.published_templates.push(rec.capability_id.clone());
                    entry.published_calls += tpl_calls;
                }
            } else if !entry.draft_templates.contains(&rec.capability_id) {
                entry.draft_templates.push(rec.capability_id.clone());
            }
        }
    }
    for entry in out.values_mut() {
        entry.published_templates.sort();
        entry.draft_templates.sort();
    }
    Ok((out, truncated))
}

fn candidate_json(candidate: &super::scoring::Candidate, evidence: Option<&CallEvidence>) -> Value {
    json!({
        "subject": candidate.subject,
        "family": candidate.family.as_str(),
        "upstream_id": candidate.upstream_id,
        "upstream_tool": candidate.upstream_tool,
        "score": round_to(candidate.score, 2),
        "tier": candidate.tier.as_str(),
        "actionable": candidate.actionable,
        "calls": candidate.calls,
        "ok_calls": candidate.ok_calls,
        "active_days": candidate.active_days,
        "longest_segment": candidate.longest_segment,
        "refined_calls": candidate.refined_calls,
        "failures": candidate.failures,
        "converged_retries": candidate.converged_retries,
        "distinct_tokens": candidate.distinct_tokens,
        "dominant_shape_ratio": candidate.dominant_shape_ratio.map(|r| round_to(r, 4)),
        "dominant_shape": evidence.and_then(|e| e.dominant_shape.clone()),
        "distinct_variants": candidate.distinct_variants,
        "avg_elapsed_ms": candidate.avg_elapsed_ms.map(|v| round_to(v, 1)),
        "avg_response_tokens": candidate.avg_response_tokens.map(|v| round_to(v, 1)),
        "breakdown": {
            "recurrence": round_to(candidate.breakdown.recurrence, 2),
            "refinement": round_to(candidate.breakdown.refinement, 2),
            "templateability": round_to(candidate.breakdown.templateability, 2),
            "cost": round_to(candidate.breakdown.cost, 2),
            "breadth": round_to(candidate.breakdown.breadth, 2),
            "reliability_penalty": round_to(candidate.breakdown.reliability_penalty, 2),
            "coverage_adjustment": round_to(candidate.breakdown.coverage_adjustment, 2)
        },
        "signals": candidate.signals,
        "coverage": {
            "status": candidate.coverage.status.as_str(),
            "templates": candidate.coverage.templates,
            "template_calls": candidate.coverage.template_calls
        },
        "reasons": candidate.reasons,
        // 最近一次调用的原文：向后兼容保留。
        "last_call_at": evidence.map(|e| e.last_ts.clone()),
        "last_outcome": evidence.map(|e| e.last_outcome.clone()),
        "last_arguments": evidence.map(|e| e.last_arguments.clone()),
        // 推荐固化样例：优先取主 SQL 结构下最近一次成功调用的入参，避免拿报错 SQL 预填草案。
        "sample_arguments": evidence.map(|e| e.sample_arguments.clone()),
    })
}

/// 候选对象的入参证据快照：同时保留最近一次调用与主结构成功样例。
struct CallEvidence {
    last_ts: String,
    last_outcome: String,
    last_arguments: Value,
    sample_arguments: Value,
    dominant_shape: Option<String>,
}

/// 定制化 tool 候选评分的唯一装配点：窗口扫描 → 事实抽取 → 覆盖态对照 → 纯函数打分 → 响应 JSON。
///
/// HTTP `GET /admin/tools/candidates` 与 MCP `admin_tool_candidates` 共用它：审计 agent 在
/// 会话里看到的排名必须与看板逐字一致，否则"为什么推荐这个"没法对照。
pub(crate) fn tool_candidates_report(
    log: &AuditLog,
    store: Option<&CapabilityStore>,
    window_days: i64,
    limit: i64,
) -> Result<Value, McpError> {
    candidates_report(log, store, window_days, limit, "live")
}

/// 后台静态审计使用的同一份装配，只是把 `source` 标成 `scheduled`。
pub(crate) fn static_audit_report(
    log: &AuditLog,
    store: Option<&CapabilityStore>,
    window_days: i64,
    limit: i64,
) -> Result<Value, McpError> {
    candidates_report(log, store, window_days, limit, "scheduled")
}

fn candidates_report(
    log: &AuditLog,
    store: Option<&CapabilityStore>,
    window_days: i64,
    limit: i64,
    source: &str,
) -> Result<Value, McpError> {
    let window_days = window_days.clamp(1, STATS_MAX_WINDOW_DAYS);
    let limit = limit.clamp(1, MAX_LIMIT);
    let to = Utc::now();
    let from_iso = (to - chrono::Duration::days(window_days)).to_rfc3339();
    let to_iso = to.to_rfc3339();
    let (observations, mut truncated) = scan_in_window(log, "tool_call", &from_iso)?;
    let (coverage_map, cov_truncated) = build_coverage_map(store, log, &from_iso)?;
    truncated |= cov_truncated;
    let (facts, index) = call_facts(&observations);
    let candidates = super::scoring::score(&facts, to.timestamp(), &coverage_map);
    if candidates.len() > limit as usize {
        truncated = true;
    }
    let top: Vec<&super::scoring::Candidate> = candidates.iter().take(limit as usize).collect();
    let items: Vec<Value> = top
        .iter()
        .map(|candidate| {
            let key: CandidateKey = (
                candidate.family,
                candidate.subject.clone(),
                candidate.upstream_id.clone(),
                candidate.upstream_tool.clone(),
            );
            let evidence = index.latest.get(&key).map(|&last_idx| {
                let last_obs = &observations[last_idx];
                let (sample_idx, dominant_shape) = candidate
                    .dominant_shape_hash
                    .as_ref()
                    .and_then(|hash| index.latest_ok_by_shape.get(&(key.clone(), hash.clone())))
                    .map(|(idx, shape)| (*idx, Some(shape.clone())))
                    .unwrap_or_else(|| {
                        let ok_idx = index.latest_ok.get(&key).copied().unwrap_or(last_idx);
                        (ok_idx, None)
                    });
                CallEvidence {
                    last_ts: last_obs.ts.clone(),
                    last_outcome: last_obs.outcome.clone(),
                    last_arguments: last_obs.arguments.clone(),
                    sample_arguments: observations[sample_idx].arguments.clone(),
                    dominant_shape,
                }
            });
            candidate_json(candidate, evidence.as_ref())
        })
        .collect();
    Ok(json!({
        "source": source,
        "generated_at": to_iso,
        "scanned_calls": observations.len(),
        "window": {"days": window_days, "from": from_iso, "to": to_iso},
        "weights": super::scoring::weights_json(),
        "truncated": truncated,
        "candidates": items
    }))
}

/// `GET /admin/tools/candidates`：定制化 tool 候选加权评分（只读，窗口/条数夹紧同统计台账）。
pub(super) async fn tool_candidates(
    State(state): State<AdminState>,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let actor = admin_actor("");
    let mut window_days = STATS_DEFAULT_WINDOW_DAYS;
    let mut limit = STATS_DEFAULT_LIMIT;
    for (key, value) in raw {
        match key.as_str() {
            "window_days" => {
                window_days = parse_page_param(
                    &state,
                    &actor,
                    "admin/tools/candidates",
                    "window_days",
                    &value,
                )?;
            }
            "limit" => {
                limit =
                    parse_page_param(&state, &actor, "admin/tools/candidates", "limit", &value)?;
            }
            _ => {
                let e = McpError::new(
                    "MCP_FILTER_UNSUPPORTED",
                    json!({"filter": key, "supported": ["window_days", "limit"]}),
                );
                return Err(reject(
                    &state,
                    &actor,
                    e,
                    json!({"surface": "admin/tools/candidates", "filter": key}),
                ));
            }
        }
    }
    let Some(log) = state.service.audit.clone() else {
        return Err(ApiError(McpError::new(
            "MCP_AUDIT_ERROR",
            json!({"hint": "审计未启用"}),
        )));
    };
    Ok(Json(
        tool_candidates_report(&log, Some(&state.store), window_days, limit).map_err(|e| {
            reject(
                &state,
                &actor,
                e,
                json!({"surface": "admin/tools/candidates"}),
            )
        })?,
    ))
}

/// 调用明细的主体投影：`id`/`role` 恒有；审计 actor 里带 `source`/`token_id` 时原样带出。
///
/// 没有 token 归属的事件不带这两个键，投影时直接省略（消费方按可选字段处理）。
pub(super) fn call_actor_json(actor: &Value) -> Value {
    let mut out = json!({
        "id": actor.get("id").cloned().unwrap_or(Value::Null),
        "role": actor.get("role").cloned().unwrap_or(Value::Null),
    });
    if let Some(obj) = out.as_object_mut() {
        for key in ["source", "token_id"] {
            if let Some(value) = actor.get(key).filter(|v| !v.is_null()) {
                obj.insert(key.to_string(), value.clone());
            }
        }
    }
    out
}

/// `GET /admin/tools/{id}/calls`：单个能力的调用明细（时间倒序，缺字段一律 null）。
///
/// `window_days` 默认 30、夹紧 1..=90：响应结构不变，但 `total` 的语义是
/// "窗口内该 id 的调用数"（审计表只追加，明细查询必须带时间边界才不会越跑越慢）。
pub(super) async fn tool_calls(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let actor = admin_actor("");
    let mut limit = DEFAULT_LIMIT;
    let mut offset = 0i64;
    let mut window_days = CALLS_DEFAULT_WINDOW_DAYS;
    for (key, value) in raw {
        match key.as_str() {
            "limit" => {
                limit = parse_page_param(&state, &actor, "admin/tools/calls", "limit", &value)?
            }
            "offset" => {
                offset = parse_page_param(&state, &actor, "admin/tools/calls", "offset", &value)?
            }
            "window_days" => {
                window_days =
                    parse_page_param(&state, &actor, "admin/tools/calls", "window_days", &value)?
            }
            _ => {
                let e = McpError::new(
                    "MCP_FILTER_UNSUPPORTED",
                    json!({"filter": key, "supported": ["limit", "offset", "window_days"]}),
                );
                return Err(reject(
                    &state,
                    &actor,
                    e,
                    json!({"surface": "admin/tools/calls", "filter": key}),
                ));
            }
        }
    }
    let limit = limit.clamp(1, MAX_LIMIT);
    let offset = offset.max(0);
    let window_days = window_days.clamp(1, CALLS_MAX_WINDOW_DAYS);
    let ts_after = (Utc::now() - chrono::Duration::days(window_days)).to_rfc3339();
    let Some(log) = state.service.audit.clone() else {
        return Err(ApiError(McpError::new(
            "MCP_AUDIT_ERROR",
            json!({"hint": "审计未启用"}),
        )));
    };
    let mut observations = scan_by_id(&log, "tool_call", &id, &ts_after)
        .map_err(|e| reject(&state, &actor, e, json!({"surface": "admin/tools/calls"})))?;
    observations.extend(
        scan_by_id(&log, "template_run", &id, &ts_after)
            .map_err(|e| reject(&state, &actor, e, json!({"surface": "admin/tools/calls"})))?,
    );
    // 时间倒序；等 ts 时后写入的排前面（先升序稳定排序，再整体反转）。
    observations.sort_by(|a, b| a.ts.cmp(&b.ts));
    observations.reverse();

    let total = observations.len();
    let calls: Vec<Value> = observations
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .map(|env| {
            // scan_by_id 只返回 tool_call/template_run 且 id 匹配，投影必然成功。
            let o = observation(&env).expect("scan_by_id 返回的事件必可投影");
            json!({
                "event_id": o.event_id,
                "ts": o.ts,
                "event_type": o.event_type,
                "object_type": o.object_type,
                "object_id": o.id,
                "actor": call_actor_json(&o.actor),
                "outcome": o.outcome,
                "tokens": null_or(o.tokens),
                "cache": null_or(o.cache),
                "elapsed_ms": null_or(o.elapsed_ms),
                "version": null_or(o.version),
                "error_code": null_or(o.error_code),
                "error_message": null_or(o.error_message),
                "arguments": o.arguments,
                "executed_script": null_or(o.executed_script),
                "bound_params": o.bound_params
            })
        })
        .collect();
    Ok(Json(json!({
        "id": id,
        "total": total,
        "limit": limit,
        "offset": offset,
        "calls": calls
    })))
}
