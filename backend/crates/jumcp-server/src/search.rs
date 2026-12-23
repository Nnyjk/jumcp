//! 能力细粒度关键词拆分与字段加权 BM25F 检索。
//!
//! 设计约束：
//! - 只在调用方已按 `scope` 硬过滤后的可见集合上检索，不持全局未过滤索引，守住“不可见与不存在同构”。
//! - 面向中英文混合 + 代码标识符（`env_air.site_aqi_daily` / `getUserOrders` / `空气质量站点日均值`）：
//!   ASCII 段按分隔符/camelCase/字母数字边界切分，CJK 段走 `jieba-rs` 搜索模式并在未切分长词上补
//!   2-gram，最大化单次调用的命中概率。
//! - 排序采用 Lucene 变体非负 IDF 的多字段 BM25F（避免小目录 `df > N/2` 时 IDF 变负）+
//!   词项覆盖度加权 + 精确/子串命中加权；无词项命中的条目不返回，空查询按 `id` 升序浏览。

use crate::catalog::{Capability, CapabilityHit, schema_summary};
use jieba_rs::Jieba;
use jumcp_core::budget::estimate_tokens;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

/// 六个检索字段的权重：标识与标签最高，表名与摘要次之，正文与参数/组基础加权。
const WEIGHT_ID: f64 = 3.5;
const WEIGHT_TAGS: f64 = 3.0;
const WEIGHT_TABLES: f64 = 2.5;
const WEIGHT_ONE_LINE: f64 = 2.2;
const WEIGHT_DESCRIPTION: f64 = 1.4;
const WEIGHT_PARAMS: f64 = 1.2;

/// 精确/短语加权与固化模板微弱优先（仅在已有词项命中时生效，不强推无关模板）。
const EXACT_ID_BOOST: f64 = 10.0;
const SUBSTRING_PRIMARY_BOOST: f64 = 3.0;
const SUBSTRING_TEXT_BOOST: f64 = 1.5;
const TEMPLATE_TIE_BOOST: f64 = 0.15;

/// 查询侧软停用词：只有当查询里还包含其它实词时才剥离，防止纯搜 `query` / `list` 变空。
const QUERY_STOPWORDS: &[&str] = &[
    "的", "了", "和", "与", "或", "按", "查", "查询", "获取", "查看", "统计", "数据", "信息",
    "工具", "能力", "接口", "模板", "the", "a", "an", "of", "for", "to", "in", "on", "by", "and",
    "or", "with", "get", "list", "query", "search", "find", "fetch", "show", "tool",
];

fn jieba() -> &'static Jieba {
    static INSTANCE: OnceLock<Jieba> = OnceLock::new();
    INSTANCE.get_or_init(Jieba::new)
}

/// 在已确定可见的能力集合上执行硬过滤 + 细粒度关键词拆分 + BM25F 排序。
pub fn search(
    capabilities: &[Capability],
    query: &str,
    kind: Option<&str>,
    group: Option<&str>,
    category: Option<&str>,
    limit: usize,
) -> Vec<CapabilityHit> {
    let filtered: Vec<&Capability> = capabilities
        .iter()
        .filter(|c| {
            (kind.is_none() || kind == Some(c.kind.as_str()))
                && (group.is_none() || group == Some(c.group.as_str()))
                && (category.is_none() || category == Some(c.category.as_str()))
        })
        .collect();
    if filtered.is_empty() || limit == 0 {
        return Vec::new();
    }

    let raw_query = query.trim().to_lowercase();
    if raw_query.is_empty() {
        let mut out: Vec<&Capability> = filtered;
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out.truncate(limit);
        return out
            .into_iter()
            .map(|c| make_hit(c, 0.0, Vec::new()))
            .collect();
    }

    let query_terms = tokenize_query(&raw_query);
    if query_terms.is_empty() {
        return Vec::new();
    }
    let unique_query: Vec<String> = dedup_preserve_order(&query_terms);
    let query_set: HashSet<&str> = unique_query.iter().map(String::as_str).collect();

    // 1. 构建每条可见能力的 6 字段词频文档。
    let docs: Vec<IndexedDoc> = filtered.iter().map(|cap| index_capability(cap)).collect();
    let n = docs.len() as f64;
    let avg_dl: f64 = docs.iter().map(|d| d.weighted_len).sum::<f64>() / n.max(1.0);

    // 2. 仅统计查询词项的文档频次（df），避免遍历整库所有词表。
    let mut df: HashMap<&str, usize> = HashMap::new();
    for doc in &docs {
        for term in &unique_query {
            if doc.term_tf.contains_key(term.as_str()) {
                *df.entry(term.as_str()).or_default() += 1;
            }
        }
    }

    // 3. 计算 BM25F + 覆盖度 + 精确/子串加权。
    // 显式单标识查询（含 `.`/`_`/`-` 且无空白，如 `cap.admin_only`、`admin_`、`admin_register_template`）：
    // - 以分隔符结尾的前缀查询要求直接子串命中，防止 `admin_` 拆成 `admin` 后在其它工具的参数说明里误召回；
    // - 完整标识查询要求直接子串命中或高词项覆盖率（≥ 2/3），保留缩略标识召回的同时滤掉单词段噪音。
    let strict_identifier = is_explicit_identifier_query(&raw_query);
    let prefix_identifier = strict_identifier && raw_query.ends_with(['.', '_', '-']);
    let normalized_query_id = raw_query.replace('-', ".");
    let mut scored: Vec<(&Capability, f64, Vec<String>)> = Vec::new();
    for (cap, doc) in filtered.iter().zip(docs.iter()) {
        let mut bm25 = 0.0;
        let mut matched: Vec<String> = Vec::new();
        for term in &unique_query {
            let Some(&tf) = doc.term_tf.get(term.as_str()) else {
                continue;
            };
            matched.push(term.clone());
            let doc_freq = *df.get(term.as_str()).unwrap_or(&0) as f64;
            // Lucene 非负 IDF：小规模目录里全集共现的词仍保持正贡献，不会反转排序。
            let idf = (1.0 + (n - doc_freq + 0.5) / (doc_freq + 0.5)).ln();
            let norm = 1.0 - BM25_B + BM25_B * (doc.weighted_len / avg_dl.max(1.0));
            bm25 += idf * (tf * (BM25_K1 + 1.0)) / (tf + BM25_K1 * norm);
        }

        let exact_boost = exact_match_boost(cap, &raw_query, &normalized_query_id, &query_set);
        if matched.is_empty() && exact_boost <= 0.0 {
            continue;
        }
        let coverage = matched.len() as f64 / unique_query.len() as f64;
        if prefix_identifier && exact_boost <= 0.0 {
            continue;
        }
        if strict_identifier && exact_boost <= 0.0 && coverage < 0.67 {
            continue;
        }
        let mut score = bm25 * (0.6 + 0.8 * coverage) + exact_boost;
        if cap.kind == "template" {
            score += TEMPLATE_TIE_BOOST;
        }
        scored.push((*cap, score, matched));
    }

    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.2.len().cmp(&a.2.len()))
            .then_with(|| (b.0.kind == "template").cmp(&(a.0.kind == "template")))
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    scored.truncate(limit);

    scored
        .into_iter()
        .map(|(cap, score, matched)| make_hit(cap, round2(score), matched))
        .collect()
}

struct IndexedDoc {
    /// 加权后的词频（BM25F：各字段 tf 乘以字段权重累加）。
    term_tf: HashMap<String, f64>,
    /// 文档加权长度，用于 BM25F 长度归一化。
    weighted_len: f64,
}

fn index_capability(cap: &Capability) -> IndexedDoc {
    let mut term_tf: HashMap<String, f64> = HashMap::new();
    let mut weighted_len = 0.0;

    // id 同时兼容 `.` 与 `-` 两种直调形态。
    let id_text = format!("{} {}", cap.id, cap.id.replace('.', "-"));
    add_field(&mut term_tf, &mut weighted_len, &id_text, WEIGHT_ID);

    if !cap.tags.is_empty() {
        add_field(
            &mut term_tf,
            &mut weighted_len,
            &cap.tags.join(" "),
            WEIGHT_TAGS,
        );
    }
    if !cap.tables.is_empty() {
        add_field(
            &mut term_tf,
            &mut weighted_len,
            &cap.tables.join(" "),
            WEIGHT_TABLES,
        );
    }
    if !cap.one_line.is_empty() {
        add_field(
            &mut term_tf,
            &mut weighted_len,
            &cap.one_line,
            WEIGHT_ONE_LINE,
        );
    }
    // description 与 one_line 完全一致时不重复累加，防止 builtin/单行描述双倍计分。
    if !cap.description.is_empty() && cap.description != cap.one_line {
        add_field(
            &mut term_tf,
            &mut weighted_len,
            &cap.description,
            WEIGHT_DESCRIPTION,
        );
    }
    let meta_text = params_and_group_text(cap);
    if !meta_text.is_empty() {
        add_field(&mut term_tf, &mut weighted_len, &meta_text, WEIGHT_PARAMS);
    }

    IndexedDoc {
        term_tf,
        weighted_len,
    }
}

fn add_field(term_tf: &mut HashMap<String, f64>, weighted_len: &mut f64, text: &str, weight: f64) {
    let tokens = tokenize_text(text);
    *weighted_len += tokens.len() as f64 * weight;
    for token in tokens {
        *term_tf.entry(token).or_default() += weight;
    }
}

/// 抽取参数名、参数说明、enum 取值、所属组与上游标识，让按过滤字段/业务组检索也能命中。
fn params_and_group_text(cap: &Capability) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !cap.group.is_empty() {
        parts.push(cap.group.clone());
    }
    if let Some(up) = &cap.upstream {
        parts.push(up.server_id.clone());
        parts.push(up.tool.clone());
    }
    if let Some(props) = cap
        .params_schema
        .get("properties")
        .and_then(Value::as_object)
    {
        for (name, spec) in props {
            parts.push(name.clone());
            if let Some(desc) = spec.get("description").and_then(Value::as_str) {
                parts.push(desc.to_string());
            }
            if let Some(enums) = spec.get("enum").and_then(Value::as_array) {
                for val in enums {
                    if let Some(s) = val.as_str() {
                        parts.push(s.to_string());
                    }
                }
            }
        }
    }
    parts.join(" ")
}

fn exact_match_boost(
    cap: &Capability,
    raw_query: &str,
    normalized_query_id: &str,
    _query_set: &HashSet<&str>,
) -> f64 {
    let id_lower = cap.id.to_lowercase();
    let id_dash = id_lower.replace('.', "-");
    if id_lower == raw_query || id_dash == raw_query || id_lower == normalized_query_id {
        return EXACT_ID_BOOST;
    }
    let mut boost = 0.0;
    if id_lower.contains(raw_query)
        || id_dash.contains(raw_query)
        || cap
            .tags
            .iter()
            .any(|t| t.to_lowercase().contains(raw_query))
        || cap
            .tables
            .iter()
            .any(|t| t.to_lowercase().contains(raw_query))
    {
        boost += SUBSTRING_PRIMARY_BOOST;
    } else if cap.one_line.to_lowercase().contains(raw_query)
        || cap.description.to_lowercase().contains(raw_query)
    {
        boost += SUBSTRING_TEXT_BOOST;
    }
    boost
}

/// 查询侧分词：与文档侧共用细粒度切分，并软剥离通用停用词（仅当保留有实词时剥离）。
pub fn tokenize_query(text: &str) -> Vec<String> {
    let raw = tokenize_text(text);
    let filtered: Vec<String> = raw
        .iter()
        .filter(|tok| !QUERY_STOPWORDS.contains(&tok.as_str()))
        .cloned()
        .collect();
    if filtered.is_empty() { raw } else { filtered }
}

/// 多粒度切分：
/// - ASCII 标识符按分隔符、camelCase 与字母/数字交界拆分（并保留长度 ≥ 2 的原段）；
/// - CJK 连续串交由 `jieba-rs` 搜索模式切分，并对未被词典拆开的 4+ 字领域复合词补 2-gram。
pub fn tokenize_text(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_alphanumeric() {
            let mut run = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() {
                    run.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            push_ascii_ident(&run, &mut out);
            continue;
        }
        if is_cjk(ch) {
            let mut run = String::new();
            while let Some(&c) = chars.peek() {
                if is_cjk(c) {
                    run.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            push_cjk_run(&run, &mut out);
            continue;
        }
        chars.next();
    }
    out
}

fn push_ascii_ident(run: &str, out: &mut Vec<String>) {
    let lowered = run.to_ascii_lowercase();
    let parts = split_camel_and_digits(run);
    if parts.len() > 1 && lowered.len() >= 2 {
        out.push(lowered);
    }
    for part in parts {
        if !part.is_empty() {
            out.push(part);
        }
    }
}

/// 拆 camelCase 与字母/数字边界：`getAQI24h` → `["get", "aqi", "24", "h"]`。
fn split_camel_and_digits(run: &str) -> Vec<String> {
    let chars: Vec<char> = run.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    for i in 0..chars.len() {
        let ch = chars[i];
        if i > 0 {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            let camel_break = (prev.is_ascii_lowercase() && ch.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && ch.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            let digit_break = prev.is_ascii_digit() != ch.is_ascii_digit();
            if (camel_break || digit_break) && !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
        }
        current.push(ch.to_ascii_lowercase());
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn push_cjk_run(run: &str, out: &mut Vec<String>) {
    let segs = jieba().cut_for_search(run, true);
    let mut emitted: HashSet<String> = HashSet::new();
    for seg in segs {
        let trimmed = seg.word.trim();
        if trimmed.is_empty() {
            continue;
        }
        if emitted.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
        // 未登录长复合词（≥4 汉字）补 2-gram，避免业务专有词因不在通用词典里而漏召回。
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() >= 4 {
            for win in chars.windows(2) {
                let bg: String = win.iter().collect();
                if emitted.insert(bg.clone()) {
                    out.push(bg);
                }
            }
        }
    }
}

fn is_explicit_identifier_query(raw_query: &str) -> bool {
    !raw_query.chars().any(char::is_whitespace)
        && raw_query.is_ascii()
        && raw_query.contains(['.', '_', '-'])
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn dedup_preserve_order(items: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if seen.insert(item.as_str()) {
            out.push(item.clone());
        }
    }
    out
}

fn make_hit(c: &Capability, score: f64, matched_terms: Vec<String>) -> CapabilityHit {
    CapabilityHit {
        id: c.id.clone(),
        kind: c.kind.clone(),
        group: c.group.clone(),
        category: c.category.clone(),
        one_line: c.one_line.clone(),
        param_summary: schema_summary(&c.params_schema),
        token_cost: estimate_tokens(&c.params_schema),
        score,
        matched_terms,
        tags: c.tags.clone(),
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tpl(id: &str, one_line: &str, tags: &[&str], tables: &[&str], params: Value) -> Capability {
        Capability {
            id: id.into(),
            kind: "template".into(),
            group: "db.read.analytics".into(),
            one_line: one_line.into(),
            description: one_line.into(),
            tags: tags.iter().map(|s| (*s).to_string()).collect(),
            tables: tables.iter().map(|s| (*s).to_string()).collect(),
            params_schema: params,
            ..Capability::new(id, "template", "db.read.analytics")
        }
    }

    #[test]
    fn splits_chinese_phrases_and_identifiers_with_high_single_call_recall() {
        let caps = vec![
            tpl(
                "env_air.site_aqi_daily",
                "按站点查询每日空气质量AQI汇总指标",
                &["空气质量", "aqi", "站点"],
                &["env_air.site_aqi"],
                json!({
                    "type": "object",
                    "properties": {
                        "site_id": {"type": "string", "description": "监测站点编号"},
                        "day": {"type": "string", "description": "统计日期"}
                    }
                }),
            ),
            tpl(
                "order.channel_summary",
                "按渠道统计订单成交额与订单量",
                &["订单", "渠道"],
                &["sales.orders"],
                json!({
                    "type": "object",
                    "properties": {
                        "channel": {"type": "string", "enum": ["app", "web"], "description": "下单渠道"}
                    }
                }),
            ),
            Capability {
                id: "ch__query".into(),
                kind: "tool".into(),
                group: "db.read.analytics".into(),
                one_line: "执行只读 SQL 查询".into(),
                ..Capability::new("ch__query", "tool", "db.read.analytics")
            },
        ];

        // 1. 中文多词不同词序查询：原先整串 contains 必 0 命中，现应一次命中并排第一。
        let hits = search(&caps, "查询 站点 空气质量 日均值", None, None, None, 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, "env_air.site_aqi_daily");
        assert!(hits[0].score > 0.0);
        assert!(!hits[0].matched_terms.is_empty());

        // 2. 英文词序打乱与标识符拆分。
        let hits = search(&caps, "daily aqi site", None, None, None, 5);
        assert_eq!(hits[0].id, "env_air.site_aqi_daily");

        // 3. 按表名命中已固化模板。
        let hits = search(&caps, "sales.orders", None, None, None, 5);
        assert_eq!(hits[0].id, "order.channel_summary");

        // 4. 按参数名 / enum 值命中。
        let hits = search(&caps, "下单渠道 web", None, None, None, 5);
        assert_eq!(hits[0].id, "order.channel_summary");

        // 5. 归一化直调名（- 代替 .）精确命中排第一。
        let hits = search(&caps, "env_air-site_aqi_daily", None, None, None, 5);
        assert_eq!(hits[0].id, "env_air.site_aqi_daily");

        // 6. 仅停用词查询（"query"）不被清空，能命中 ch__query。
        let hits = search(&caps, "query", None, None, None, 5);
        assert_eq!(hits[0].id, "ch__query");
    }

    #[test]
    fn camel_case_and_digit_boundaries_are_split() {
        let tokens = tokenize_text("getUserAQI24h_report");
        assert!(tokens.contains(&"get".to_string()));
        assert!(tokens.contains(&"user".to_string()));
        assert!(tokens.contains(&"aqi".to_string()));
        assert!(tokens.contains(&"24".to_string()));
        assert!(tokens.contains(&"report".to_string()));
    }
}
