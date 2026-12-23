//! SQL 族的词法级前置拦截：第三方 SQL 到达上游之前的最后一道闸门。
//!
//! 为什么不用 `jumcp-sqlguard::validate`：那条路径面向**已知方言**的通用只读入口，
//! 规则集（可执行注释、行锁、函数黑名单）与本层契约（固定 rule 名、LIMIT 上限、
//! 纯聚合放行、审计按 rule 聚合）不对应；且它要求先选定解析方言，而第三方工具的
//! SQL 方言不可静态确定。这里只做与契约一一对应的词法级判定，不解析 AST。

use super::{Family, PreflightConfig, Rejection, reject};
use serde_json::Value;

/// 工具入参里代表 SQL 的字段名（按顺序取第一个非空字符串）。
const SQL_ARGUMENT_KEYS: &[&str] = &["sql", "query", "statement"];

/// 写/DDL/管理类关键字：任何位置出现都说明不是只读查询。
const WRITE_KEYWORDS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "ALTER", "DROP", "CREATE", "TRUNCATE", "RENAME", "GRANT",
    "REVOKE", "ATTACH", "DETACH", "OPTIMIZE", "SYSTEM", "KILL", "SET",
];

/// 绕过表/库白名单的字典/Join 取值函数（ClickHouse 方言特有）。
const BYPASS_FUNCTIONS: &[&str] = &["dictget", "dictgetordefault", "joinget"];

/// 是否命中外部访问/执行类危险函数：本层的绕过名单 + `jumcp-sqlguard` 的 ClickHouse 名单共用一份。
///
/// 两套词法扫描面向的方言不同（本层未知方言、L4 已选定方言），但"哪些函数能读写外部资源"
/// 是同一份事实，分头维护只会让一边漏名单。
fn is_dangerous_function(lowered: &str) -> bool {
    BYPASS_FUNCTIONS.contains(&lowered)
        || jumcp_sqlguard::CLICKHOUSE_DANGEROUS_FUNCTIONS.contains(&lowered)
}

/// 聚合函数：无 WHERE、无 LIMIT 但只返回聚合值时不会是全表结果集。
const AGGREGATE_FUNCTIONS: &[&str] = &["count", "sum", "avg", "min", "max", "uniq", "quantile"];

/// FROM/JOIN 引用区的结束词：到这里表引用已经结束，后续是条件/分组/排序等。
const TABLE_CLAUSE_BOUNDARIES: &[&str] = &[
    "where",
    "prewhere",
    "group",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "except",
    "intersect",
    "join",
    "on",
    "using",
    "settings",
    "format",
    "sample",
    "window",
    "qualify",
    "into",
    "from",
    "select",
    "with",
    "final",
];

/// 从工具入参里取出待校验的 SQL：`sql` → `query` → `statement`，优先取第一个非空字符串。
///
/// 只认这三个字段：其余字段（表名、过滤条件）由上游自己解释，本层无权也不该猜。
/// 三个字段都存在但全为空白时**仍返回空白串**：那是"声明了 SQL 却什么都没给"，
/// 必须走 `empty` 拒绝而不是被当成非 SQL 调用放过去。
pub fn sql_argument(arguments: &Value) -> Option<&str> {
    let map = arguments.as_object()?;
    let mut blank: Option<&str> = None;
    for key in SQL_ARGUMENT_KEYS {
        let Some(sql) = map.get(*key).and_then(Value::as_str) else {
            continue;
        };
        if !sql.trim().is_empty() {
            return Some(sql);
        }
        blank.get_or_insert(sql);
    }
    blank
}

/// 校验一条即将发往第三方的 SQL 是否允许执行。
///
/// 规则（每条固定 `rule` 名，顺序即优先级）：
///
/// | rule | 触发 |
/// |---|---|
/// | `empty` | trim 后为空 |
/// | `comment` | 含 `--` 或 `/*`（注释是常见的注入/绕过载体） |
/// | `not_select` | 首个关键字不是 `SELECT` / `WITH`（允许前置括号） |
/// | `multiple_statements` | 去掉字符串字面量与结尾分号后仍含 `;` |
/// | `write_statement` | 出现写/DDL/管理关键字（跳过字符串字面量与 `db.x` 限定名里的库名） |
/// | `system_table` | 引用 `system.` 前缀的表 |
/// | `bypass_function` | 调用字典/Join 取值函数或外部访问/执行类函数（`dictGet` / `joinGet` / `url` / `file` / `s3` / `remote` 等，名单与 `jumcp-sqlguard` 共用） |
/// | `schema_out_of_scope` | `FROM` / `JOIN` 引用区的 `db.table` 里 `db` 不在白名单（白名单为空则跳过） |
/// | `limit_too_large` | 存在 `LIMIT n` 且 `n > max_limit` |
/// | `unbounded` | 既无 `LIMIT` 也无 `WHERE`，且不是纯聚合查询 |
///
/// 判定全部基于**词法**：字符串字面量先被抹成空白，因此字面量里的 `;`、`DROP`、
/// `--` 都不会误伤；注释本身被拒绝，所以不需要在注释里做关键字判定。
pub fn check(sql: &str, cfg: &PreflightConfig) -> Result<(), Rejection> {
    if sql.trim().is_empty() {
        return Err(reject(
            Family::Sql,
            "empty",
            "SQL 为空：没有可执行的语句。",
            "传入一条 SELECT 查询后重试。",
        ));
    }

    let masked = mask(sql);
    if masked.has_comment {
        return Err(reject(
            Family::Sql,
            "comment",
            "SQL 含注释（-- 或 /* */）：注释常用于隐藏注入片段。",
            "删除注释后重试。",
        ));
    }

    let tokens = tokenize(&masked.text);
    match tokens.iter().find(|token| **token != Token::Punct('(')) {
        Some(Token::Word(word))
            if word.eq_ignore_ascii_case("select") || word.eq_ignore_ascii_case("with") => {}
        _ => {
            return Err(reject(
                Family::Sql,
                "not_select",
                "只允许 SELECT / WITH 查询，当前语句不是查询。",
                "把语句改写为 SELECT ...（或 WITH ... SELECT ...）后重试；写操作请走其他通道。",
            ));
        }
    }

    reject_multiple_statements(&tokens)?;
    reject_write_keywords(&tokens)?;
    reject_system_tables(&tokens)?;
    reject_bypass_functions(&tokens)?;
    reject_schema_out_of_scope(&tokens, cfg)?;
    reject_bounded(&tokens, cfg)
}

/// 抽取 SQL 里 `FROM` / `JOIN` 引用的表名（`db.table` 形式保留库前缀，全部小写）。
///
/// 只服务候选评分与检索投影：把"同一个令牌反复查某张表"归到同一个热点上。因此宁可少取
/// （子查询的 `FROM` 由同一次扫描后续命中），也不做 AST 解析——下游只需要稳定的聚合键。
pub fn table_refs(sql: &str) -> Vec<String> {
    let masked = mask(sql);
    let tokens = tokenize(&masked.text);
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let Token::Word(keyword) = tokens[index] else {
            index += 1;
            continue;
        };
        if !(keyword.eq_ignore_ascii_case("from") || keyword.eq_ignore_ascii_case("join")) {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        while let Some(Token::Word(name)) = tokens.get(cursor).copied() {
            if TABLE_CLAUSE_BOUNDARIES.contains(&name.to_ascii_lowercase().as_str()) {
                break;
            }
            let mut table = name.to_ascii_lowercase();
            cursor += 1;
            if tokens.get(cursor) == Some(&Token::Punct('.'))
                && let Some(Token::Word(column)) = tokens.get(cursor + 1).copied()
            {
                table.push('.');
                table.push_str(&column.to_ascii_lowercase());
                cursor += 2;
            }
            if !out.contains(&table) {
                out.push(table);
            }
            // 逗号连接的多表：`FROM a, b`。
            if tokens.get(cursor) == Some(&Token::Punct(',')) {
                cursor += 1;
                continue;
            }
            break;
        }
        index = cursor.max(index + 1);
    }
    out
}

/// 生成 SQL 结构骨架（Query Shape）：擦除字符串与数字字面量并归一 `IN (...)` 列表。
///
/// 用于区分"同结构反复变参（高模板化价值）"与"随机 ad-hoc 探索"：不引入 AST 解析器，
/// 复用本层同一套词法边界规则（字符串/注释/标识符），确保与表引用抽取口径一致。
pub fn sql_shape(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        if current.is_whitespace() {
            index += 1;
            continue;
        }
        // 单引号字符串字面量 → 占位符 `?`。
        if current == '\'' {
            index += 1;
            while index < chars.len() {
                let inner = chars[index];
                if inner == '\\' && index + 1 < chars.len() {
                    index += 2;
                    continue;
                }
                if inner == '\'' {
                    if index + 1 < chars.len() && chars[index + 1] == '\'' {
                        index += 2;
                        continue;
                    }
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push("?".to_string());
            continue;
        }
        // 双引号 / 反引号标识符保留原名（小写），避免把不同列名/表名混成同一结构。
        if matches!(current, '"' | '`') {
            let quote = current;
            index += 1;
            let mut ident = String::new();
            while index < chars.len() {
                let inner = chars[index];
                if inner == quote {
                    if index + 1 < chars.len() && chars[index + 1] == quote {
                        ident.push(quote);
                        index += 2;
                        continue;
                    }
                    index += 1;
                    break;
                }
                ident.push(inner.to_ascii_lowercase());
                index += 1;
            }
            if !ident.is_empty() {
                tokens.push(ident);
            }
            continue;
        }
        // 跳过行注释 / 块注释。
        if current == '-' && chars.get(index + 1) == Some(&'-') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index < chars.len() {
                if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        // 数字字面量（含小数/科学计数法）→ `?`；前置一元负号若紧跟操作符/括号也合并进 `?`。
        if current.is_ascii_digit() {
            index += 1;
            while index < chars.len() && chars[index].is_ascii_digit() {
                index += 1;
            }
            if chars.get(index) == Some(&'.')
                && chars.get(index + 1).is_some_and(char::is_ascii_digit)
            {
                index += 1;
                while index < chars.len() && chars[index].is_ascii_digit() {
                    index += 1;
                }
            }
            if matches!(chars.get(index), Some('e' | 'E')) {
                let mut look = index + 1;
                if matches!(chars.get(look), Some('+' | '-')) {
                    look += 1;
                }
                if chars.get(look).is_some_and(char::is_ascii_digit) {
                    index = look;
                    while index < chars.len() && chars[index].is_ascii_digit() {
                        index += 1;
                    }
                }
            }
            if tokens.last().map(String::as_str) == Some("-")
                && tokens.len() >= 2
                && matches!(
                    tokens[tokens.len() - 2].as_str(),
                    "(" | "," | "=" | "<" | ">" | "+" | "-" | "*" | "/" | "where" | "and" | "or"
                )
            {
                tokens.pop();
            }
            tokens.push("?".to_string());
            continue;
        }
        if is_word_char(current) {
            let mut word = String::new();
            while index < chars.len() && is_word_char(chars[index]) {
                word.push(chars[index].to_ascii_lowercase());
                index += 1;
            }
            tokens.push(word);
            continue;
        }
        // 结尾分号不影响查询结构，其余标点原样保留。
        if current != ';' {
            tokens.push(current.to_string());
        }
        index += 1;
    }
    collapse_in_lists(&tokens).join(" ")
}

/// 把 `in ( ? , ? , ... )` 折叠为 `in ( ? )`，防止参数个数不同把同一查询拆成多种结构。
fn collapse_in_lists(tokens: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == "in" && tokens.get(i + 1).map(String::as_str) == Some("(") {
            let mut j = i + 2;
            let mut all_placeholders = j < tokens.len();
            let mut saw_placeholder = false;
            while j < tokens.len() && tokens[j] != ")" {
                if tokens[j] == "?" {
                    saw_placeholder = true;
                } else if tokens[j] != "," {
                    all_placeholders = false;
                    break;
                }
                j += 1;
            }
            if all_placeholders && saw_placeholder && tokens.get(j).map(String::as_str) == Some(")")
            {
                out.push("in".to_string());
                out.push("(".to_string());
                out.push("?".to_string());
                out.push(")".to_string());
                i = j + 1;
                continue;
            }
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

/// 掩码后的 SQL：字符串字面量内容替换为空格，注释同样抹掉并只保留"出现过"的标记。
struct Masked {
    text: String,
    has_comment: bool,
}

/// 把字符串字面量与注释逐字符替换为空白（引号、注释定界符一并抹掉），只留"出现过注释"的标记。
///
/// 为什么必须抹字符串：`WHERE name = 'a; DROP TABLE t'` 里的分号与关键字是数据，
/// 不是语句结构；不抹会误杀合法查询。抹掉后剩下的才是语句结构，后续规则只对它判定。
fn mask(sql: &str) -> Masked {
    let chars: Vec<char> = sql.chars().collect();
    let mut text = String::with_capacity(sql.len());
    let mut has_comment = false;
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        if matches!(current, '\'' | '"' | '`') {
            let quote = current;
            text.push(' ');
            index += 1;
            while index < chars.len() {
                let inner = chars[index];
                if inner == '\\' && index + 1 < chars.len() {
                    text.push(' ');
                    text.push(' ');
                    index += 2;
                    continue;
                }
                if inner == quote {
                    // 连写两个引号是转义，不是字面量结束。
                    if index + 1 < chars.len() && chars[index + 1] == quote {
                        text.push(' ');
                        text.push(' ');
                        index += 2;
                        continue;
                    }
                    text.push(' ');
                    index += 1;
                    break;
                }
                text.push(' ');
                index += 1;
            }
            continue;
        }
        if current == '-' && chars.get(index + 1) == Some(&'-') {
            has_comment = true;
            while index < chars.len() && chars[index] != '\n' {
                text.push(' ');
                index += 1;
            }
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'*') {
            has_comment = true;
            text.push_str("  ");
            index += 2;
            while index < chars.len() {
                if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    text.push_str("  ");
                    index += 2;
                    break;
                }
                text.push(' ');
                index += 1;
            }
            continue;
        }
        text.push(current);
        index += 1;
    }
    Masked { text, has_comment }
}

/// 词法单元：只有"单词"与"标点"两类，空白一律丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    Punct(char),
}

fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, current)) = chars.next() {
        if current.is_whitespace() {
            continue;
        }
        if is_word_char(current) {
            let mut end = start + current.len_utf8();
            while let Some(&(next_index, next)) = chars.peek() {
                if !is_word_char(next) {
                    break;
                }
                end = next_index + next.len_utf8();
                chars.next();
            }
            tokens.push(Token::Word(&text[start..end]));
            continue;
        }
        tokens.push(Token::Punct(current));
    }
    tokens
}

fn is_word_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// 该单词是否属于 `x.word` / `word.x` 形式的限定名（此时它是库名/列名，不是语句关键字）。
fn is_qualified(tokens: &[Token<'_>], index: usize) -> bool {
    let previous_is_dot = index > 0 && tokens[index - 1] == Token::Punct('.');
    let next_is_dot = tokens.get(index + 1) == Some(&Token::Punct('.'));
    previous_is_dot || next_is_dot
}

fn reject_multiple_statements(tokens: &[Token<'_>]) -> Result<(), Rejection> {
    let mut body = tokens;
    if body.last() == Some(&Token::Punct(';')) {
        body = &body[..body.len() - 1];
    }
    if body.contains(&Token::Punct(';')) {
        return Err(reject(
            Family::Sql,
            "multiple_statements",
            "一次只允许执行一条 SQL，检测到多条语句。",
            "只保留其中一条 SELECT，去掉其它语句后重试。",
        ));
    }
    Ok(())
}

fn reject_write_keywords(tokens: &[Token<'_>]) -> Result<(), Rejection> {
    for (index, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else {
            continue;
        };
        let upper = word.to_ascii_uppercase();
        if !WRITE_KEYWORDS.contains(&upper.as_str()) || is_qualified(tokens, index) {
            continue;
        }
        return Err(reject(
            Family::Sql,
            "write_statement",
            format!("SQL 含写/DDL/管理关键字 {upper}，只允许只读查询。"),
            format!("去掉 {upper} 对应的语句，只保留 SELECT 后重试。"),
        ));
    }
    Ok(())
}

fn reject_system_tables(tokens: &[Token<'_>]) -> Result<(), Rejection> {
    for (index, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else {
            continue;
        };
        if !word.eq_ignore_ascii_case("system") {
            continue;
        }
        // 只跳过 `db.system` 这种被别人限定的写法：`system.tables` 本身就是要拒的形状。
        if index > 0 && tokens[index - 1] == Token::Punct('.') {
            continue;
        }
        if tokens.get(index + 1) == Some(&Token::Punct('.'))
            && matches!(tokens.get(index + 2), Some(Token::Word(_)))
        {
            return Err(reject(
                Family::Sql,
                "system_table",
                "禁止查询 system.* 系统表。",
                "改为查询业务库中的表，不要引用 system.*。",
            ));
        }
    }
    Ok(())
}

fn reject_bypass_functions(tokens: &[Token<'_>]) -> Result<(), Rejection> {
    for (index, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else {
            continue;
        };
        let lowered = word.to_ascii_lowercase();
        if !is_dangerous_function(&lowered) {
            continue;
        }
        if tokens.get(index + 1) != Some(&Token::Punct('(')) {
            continue;
        }
        let reason = if BYPASS_FUNCTIONS.contains(&lowered.as_str()) {
            "它绕过表名/库白名单校验"
        } else {
            "它能访问外部资源或执行进程，绕过只读与表范围约束"
        };
        return Err(reject(
            Family::Sql,
            "bypass_function",
            format!("禁止调用 {word}：{reason}。"),
            "改用普通 SELECT ... FROM <表> 读取同样的数据。",
        ));
    }
    Ok(())
}

/// 校验 FROM/JOIN 引用区的库名：`db.table` 的 `db` 必须在白名单内。
///
/// 只看表引用区而不是全句的 `x.y`：SELECT 列表与 WHERE 里的 `t.column` 是别名引用，
/// 按它们判库名会把正常查询误杀。
fn reject_schema_out_of_scope(
    tokens: &[Token<'_>],
    cfg: &PreflightConfig,
) -> Result<(), Rejection> {
    if cfg.allowed_schemas.is_empty() {
        return Ok(());
    }
    let allowed: Vec<String> = cfg
        .allowed_schemas
        .iter()
        .map(|schema| schema.to_ascii_lowercase())
        .collect();
    for (index, token) in tokens.iter().enumerate() {
        let Token::Word(keyword) = token else {
            continue;
        };
        if !(keyword.eq_ignore_ascii_case("from") || keyword.eq_ignore_ascii_case("join")) {
            continue;
        }
        let mut cursor = index + 1;
        while cursor < tokens.len() {
            if let Token::Word(boundary) = tokens[cursor]
                && TABLE_CLAUSE_BOUNDARIES.contains(&boundary.to_ascii_lowercase().as_str())
            {
                break;
            }
            if let Some(Token::Word(schema)) = tokens.get(cursor).copied()
                && tokens.get(cursor + 1) == Some(&Token::Punct('.'))
                && matches!(tokens.get(cursor + 2), Some(Token::Word(_)))
                && starts_like_identifier(schema)
                && !allowed.contains(&schema.to_ascii_lowercase())
            {
                return Err(reject(
                    Family::Sql,
                    "schema_out_of_scope",
                    format!("SQL 引用了允许范围外的库 {schema}。"),
                    format!(
                        "只查询允许的库（{}），或联系管理员加入 JUMCP_SQL_ALLOWED_SCHEMAS。",
                        cfg.allowed_schemas.join(", ")
                    ),
                ));
            }
            cursor += 1;
        }
    }
    Ok(())
}

/// 库名必须像标识符：排除 `1.5` 这类数字字面量被误当成 `db.table`。
fn starts_like_identifier(word: &str) -> bool {
    word.chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
}

/// LIMIT 上限与"大范围扫描"判定。
///
/// 这里的 `WHERE` 视为范围收敛：点查（`WHERE id = 1`）不需要 LIMIT 也不构成大范围扫描；
/// 无 WHERE 的宽查询必须显式 LIMIT，上限由配置钉死。
fn reject_bounded(tokens: &[Token<'_>], cfg: &PreflightConfig) -> Result<(), Rejection> {
    let mut largest_limit: Option<i64> = None;
    let mut too_large: Option<i64> = None;
    for (index, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else {
            continue;
        };
        if !word.eq_ignore_ascii_case("limit") || is_qualified(tokens, index) {
            continue;
        }
        let Some(value) = limit_value(tokens, index) else {
            continue;
        };
        largest_limit = Some(largest_limit.map_or(value, |current| current.max(value)));
        if value > cfg.max_limit {
            too_large = Some(value);
        }
    }

    if let Some(value) = too_large {
        return Err(reject(
            Family::Sql,
            "limit_too_large",
            format!("LIMIT {value} 超过单次查询上限 {}。", cfg.max_limit),
            format!(
                "把 LIMIT 改为 ≤{}（或缩小 WHERE 范围分页取数）后重试。",
                cfg.max_limit
            ),
        ));
    }

    let has_limit = largest_limit.is_some();
    let has_where = tokens
        .iter()
        .any(|token| matches!(token, Token::Word(word) if word.eq_ignore_ascii_case("where")));
    if has_limit || has_where {
        return Ok(());
    }
    let aggregate_only = !has_select_star(tokens) && has_aggregate(tokens);
    if aggregate_only {
        return Ok(());
    }
    Err(reject(
        Family::Sql,
        "unbounded",
        "查询既无 LIMIT 也无 WHERE，会全表/全范围扫描。",
        format!("加上 LIMIT（≤{}）或 WHERE 过滤条件后重试。", cfg.max_limit),
    ))
}

/// 取 `LIMIT` 后的行数：`LIMIT n`、`LIMIT offset, n`（取第二个数字）、`LIMIT n OFFSET m`（取 n）。
fn limit_value(tokens: &[Token<'_>], index: usize) -> Option<i64> {
    let Some(Token::Word(first)) = tokens.get(index + 1).copied() else {
        return None;
    };
    let first_value = first.parse::<i64>().ok()?;
    if tokens.get(index + 2) == Some(&Token::Punct(','))
        && let Some(Token::Word(second)) = tokens.get(index + 3).copied()
    {
        return second.parse::<i64>().ok().or(Some(first_value));
    }
    Some(first_value)
}

fn has_select_star(tokens: &[Token<'_>]) -> bool {
    tokens.windows(2).any(|pair| {
        matches!(pair[0], Token::Word(word) if word.eq_ignore_ascii_case("select"))
            && pair[1] == Token::Punct('*')
    })
}

fn has_aggregate(tokens: &[Token<'_>]) -> bool {
    tokens.windows(2).any(|pair| {
        matches!(pair[0], Token::Word(word)
            if AGGREGATE_FUNCTIONS.contains(&word.to_ascii_lowercase().as_str()))
            && pair[1] == Token::Punct('(')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn allow(sql: &str) -> Result<(), Rejection> {
        check(sql, &PreflightConfig::default())
    }

    /// 字面量里的分号/关键字/注释都是数据：抹不干净会误杀合法查询。
    #[test]
    fn string_literals_are_not_statement_structure() {
        assert_eq!(
            allow("SELECT id FROM env_air.t WHERE name = 'a; DROP TABLE t' AND id = 1"),
            Ok(())
        );
        assert_eq!(
            allow("SELECT id FROM env_air.t WHERE note = '-- x' AND id = 1"),
            Ok(())
        );
    }

    #[test]
    fn cte_is_a_query() {
        assert_eq!(
            allow("WITH x AS (SELECT 1 AS id) SELECT id FROM env_air.t WHERE id = 1"),
            Ok(())
        );
    }

    /// `LIMIT offset, rows` 的行数是第二个数字：按 offset 判上限会把分页查询全部误杀。
    #[test]
    fn limit_offset_form_reads_the_row_count() {
        assert_eq!(allow("SELECT id FROM env_air.t LIMIT 5, 1000"), Ok(()));
        assert_eq!(
            allow("SELECT id FROM env_air.t LIMIT 5, 5000")
                .expect_err("行数超限必须拒绝")
                .rule,
            "limit_too_large"
        );
    }

    #[test]
    fn schema_rule_skips_alias_references() {
        let cfg = PreflightConfig {
            allowed_schemas: vec!["env_air".into()],
            ..PreflightConfig::default()
        };
        // SELECT 列表与 WHERE 里的 `t.col` 是别名引用，不是库名。
        assert_eq!(
            check(
                "SELECT t.id FROM env_air.t AS t WHERE t.kind = 'a' LIMIT 10",
                &cfg
            ),
            Ok(())
        );
        assert_eq!(
            check("SELECT id FROM other.t LIMIT 10", &cfg)
                .expect_err("白名单外的库必须拒绝")
                .rule,
            "schema_out_of_scope"
        );
    }

    #[test]
    fn blank_sql_argument_still_counts_as_sql() {
        assert_eq!(sql_argument(&json!({"sql": "  "})), Some("  "));
        assert_eq!(
            sql_argument(&json!({"sql": "  ", "query": "SELECT 1 LIMIT 1"})),
            Some("SELECT 1 LIMIT 1")
        );
        assert_eq!(sql_argument(&json!({"msg": "hi"})), None);
        assert_eq!(sql_argument(&json!({"sql": 5})), None);
    }

    /// 表引用抽取：逗号多表、JOIN、库前缀、去重；子查询里的 FROM 也各自命中。
    #[test]
    fn table_refs_collects_from_and_join_targets() {
        assert_eq!(
            table_refs("SELECT a.id FROM Env_Air.a JOIN env_air.b ON a.id = b.id LIMIT 10"),
            vec!["env_air.a".to_string(), "env_air.b".to_string()]
        );
        assert_eq!(
            table_refs("SELECT 1 FROM t1, t2 WHERE t1.id = t2.id"),
            vec!["t1".to_string(), "t2".to_string()]
        );
        assert_eq!(
            table_refs("SELECT * FROM (SELECT id FROM inner_t) x LIMIT 1"),
            vec!["inner_t".to_string()]
        );
        assert!(table_refs("SELECT 1").is_empty());
        assert!(
            table_refs("SELECT id FROM t WHERE note = 'from fake'").len() == 1,
            "字面量里的 from 是数据"
        );
    }

    /// SQL 结构骨架：只擦除字面量并折叠 IN 列表，保留表名/列名与结构差异。
    #[test]
    fn sql_shape_normalizes_literals_and_in_lists() {
        let a = sql_shape(
            "SELECT day, count(*) FROM Env_Air.orders WHERE day = '2026-12-01' AND site_id = 10 LIMIT 50;",
        );
        let b = sql_shape(
            "select day, count(*) from env_air.orders where day = '2026-12-02' and site_id = 99 limit 100",
        );
        assert_eq!(a, b);
        assert_eq!(
            sql_shape("SELECT id FROM t WHERE id IN (1, 2, 3)"),
            sql_shape("SELECT id FROM t WHERE id IN (10, 20)")
        );
        assert_ne!(
            sql_shape("SELECT id FROM env_air.orders WHERE day = '2026-12-01'"),
            sql_shape("SELECT count(*) FROM env_air.orders GROUP BY city")
        );
    }
}
