//! 定制化 tool 候选多维度价值评分：端到端契约（审计事实 + 注册表模板 → `/admin/tools/candidates`）。
//!
//! 断言直接落在真实实现上：事件按上游工具调用的真实载荷形状写进审计库，再走 HTTP 管理面，
//! 因此"事实抽取 → 覆盖态对照 → 纯函数多维打分 → 响应投影"整条链一起被锁住。

use crate::fixtures::*;
use crate::support::*;
use axum::http::StatusCode;
use serde_json::{Value, json};

/// 上游工具归属：SQL 族的候选都挂在这个 `(upstream_id, upstream_tool)` 下。
const SQL_UPSTREAM: (&str, &str) = ("ch", "query");

fn sql(table: &str) -> Value {
    json!({"sql": format!("SELECT id FROM {table} LIMIT 10")})
}

fn sql_day(table: &str, day: &str) -> Value {
    json!({"sql": format!("SELECT id FROM {table} WHERE day = '{day}' LIMIT 10")})
}

fn candidates_of(body: &Value) -> Vec<Value> {
    body["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .map(|c| c["subject"].clone())
        .collect()
}

fn find_candidate<'a>(body: &'a Value, subject: &str) -> &'a Value {
    body["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .find(|c| c["subject"] == json!(subject))
        .unwrap_or_else(|| panic!("候选里缺少 {subject}: {body}"))
}

fn has_signal(candidate: &Value, name: &str) -> bool {
    candidate["signals"]
        .as_array()
        .is_some_and(|list| list.iter().any(|v| v == name))
}

/// 多维评分基础契约：连续调用产生正分且输出 breakdown/signals/tier/sample_arguments；
/// 单次调用、从未成功与内置工具调用都不入选。
#[tokio::test]
async fn consecutive_refinement_weights_the_tail_of_a_segment() {
    let h = harness();
    for (index, minutes) in [60, 59, 58, 57, 56, 55].into_iter().enumerate() {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            sql_day("env_air.orders", &format!("2026-12-0{}", index + 1)),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    // 单次成功调用：没有复现/收紧证据，不该出现在候选里。
    upstream_call(
        &h.audit,
        40,
        "tok-a",
        "ok",
        sql("env_air.customers"),
        SQL_UPSTREAM.0,
        SQL_UPSTREAM.1,
    );
    // 内置工具调用（无 upstream 归属）：不参与候选。
    for minutes in [30, 29, 28] {
        tool_call(&h.audit, minutes, "s-builtin", "ok", Some(10));
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["window"]["days"], json!(7), "默认窗口 7 天");
    assert_eq!(body["truncated"], json!(false));
    assert_eq!(body["weights"]["refine_step"], json!(1.0));
    assert_eq!(body["weights"]["segment_gap_seconds"], json!(600));
    assert_eq!(body["weights"]["multi_day_bonus"], json!(2.5));

    let orders = find_candidate(&body, "env_air.orders");
    assert_eq!(orders["family"], json!("sql"));
    assert_eq!(orders["upstream_id"], json!("ch"));
    assert_eq!(orders["upstream_tool"], json!("query"));
    assert_eq!(orders["actionable"], json!(true));
    assert_eq!(orders["calls"], json!(6));
    assert_eq!(orders["ok_calls"], json!(6));
    assert_eq!(orders["longest_segment"], json!(6));
    assert_eq!(orders["refined_calls"], json!(3), "后半段 3 次被加权");
    assert_eq!(orders["failures"], json!(0));
    assert_eq!(orders["distinct_tokens"], json!(1));
    assert_eq!(orders["dominant_shape_ratio"], json!(1.0));
    assert_eq!(orders["distinct_variants"], json!(6));
    assert_eq!(orders["coverage"]["status"], json!("uncovered"));
    assert!(has_signal(orders, "parameterizable"), "{orders}");
    assert!(has_signal(orders, "one_off_burst"), "{orders}");
    assert_eq!(orders["breakdown"]["refinement"], json!(6.0));
    assert!(
        orders["breakdown"]["templateability"]
            .as_f64()
            .is_some_and(|v| v >= 4.5),
        "{orders}"
    );
    assert!(
        orders["dominant_shape"]
            .as_str()
            .is_some_and(|s| s.contains("where day = ?")),
        "{orders}"
    );
    assert_eq!(
        orders["sample_arguments"],
        sql_day("env_air.orders", "2026-12-06")
    );

    assert_eq!(
        candidates_of(&body),
        vec![json!("env_air.orders")],
        "单次调用与内置调用都不入候选"
    );

    assert_eq!(body["source"], json!("live"));
    assert!(
        body["generated_at"].as_str().is_some_and(|s| !s.is_empty()),
        "{body}"
    );
    assert_eq!(body["scanned_calls"], json!(10), "窗口内全部 tool_call");
    assert_eq!(orders["last_outcome"], json!("ok"));
    assert_eq!(
        orders["last_arguments"],
        sql_day("env_air.orders", "2026-12-06")
    );
}

/// 跨天稳定复用 + 固定 SQL 变参应高于单日突发 ad-hoc 探索，且 sample_arguments 避开末尾失败入参。
#[tokio::test]
async fn recurring_parameterizable_outranks_adhoc_and_picks_successful_sample() {
    let h = harness();
    // 跨 4 天每天 1 次同结构变参查询（旧规则得 0 分，新模型应排第一且为 high）。
    for day in [3, 2, 1, 0] {
        upstream_call(
            &h.audit,
            day * 24 * 60 + 15,
            "tok-a",
            "ok",
            sql_day("env_air.daily_kpi", &format!("2026-12-1{day}")),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    // 再追加一条最近失败调用：last_arguments 记录失败原文，但 sample_arguments 仍保留成功主结构 SQL。
    upstream_call(
        &h.audit,
        5,
        "tok-a",
        "error",
        json!({"sql": "SELECT broken_col FROM env_air.daily_kpi LIMIT 1"}),
        SQL_UPSTREAM.0,
        SQL_UPSTREAM.1,
    );
    // 单日 4 次结构完全不同的 ad-hoc 探索。
    for (idx, minutes) in [40, 39, 38, 37].into_iter().enumerate() {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            json!({"sql": format!("SELECT col_{idx}, count(*) FROM env_air.adhoc GROUP BY col_{idx} LIMIT 10")}),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        candidates_of(&body),
        vec![json!("env_air.daily_kpi"), json!("env_air.adhoc")]
    );
    let kpi = find_candidate(&body, "env_air.daily_kpi");
    assert_eq!(kpi["active_days"], json!(4));
    assert_eq!(kpi["tier"], json!("high"));
    assert!(has_signal(kpi, "recurring"), "{kpi}");
    assert!(has_signal(kpi, "parameterizable"), "{kpi}");
    assert_eq!(
        kpi["last_arguments"],
        json!({"sql": "SELECT broken_col FROM env_air.daily_kpi LIMIT 1"})
    );
    assert_eq!(
        kpi["sample_arguments"],
        sql_day("env_air.daily_kpi", "2026-12-10"),
        "推荐样例必须取主结构最近一次成功 SQL，而不是最后一次失败 SQL"
    );

    let adhoc = find_candidate(&body, "env_air.adhoc");
    assert!(has_signal(adhoc, "ad_hoc_diverse"), "{adhoc}");
}

/// 区分“试错后收敛成功（正收益）”与“未收敛持续失败（扣分/出局）”。
#[tokio::test]
async fn failed_calls_distinguish_convergence_from_unconverged_errors() {
    let h = harness();
    // 试错后收敛：先错 2 次后成功 2 次 → 试错收敛加分，未收敛失败为 0。
    for (minutes, outcome) in [(50, "error"), (49, "error"), (48, "ok"), (47, "ok")] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            outcome,
            sql("env.converged"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    // 末尾失败（未收敛）：2 次成功 + 1 次失败 → 扣 2.0 分。
    for (minutes, outcome) in [(30, "ok"), (29, "ok"), (28, "error")] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            outcome,
            sql("env.flaky"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    // 全部失败：直接出局。
    for minutes in [20, 19] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "error",
            sql("env.broken"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let converged = find_candidate(&body, "env.converged");
    let flaky = find_candidate(&body, "env.flaky");
    assert_eq!(converged["converged_retries"], json!(2));
    assert_eq!(converged["breakdown"]["reliability_penalty"], json!(0.0));
    assert!(has_signal(converged, "trial_and_error_converged"));
    assert_eq!(flaky["breakdown"]["reliability_penalty"], json!(-2.0));
    assert!(
        converged["score"].as_f64().unwrap() > flaky["score"].as_f64().unwrap(),
        "试错收敛对象应排在末尾失败对象之前"
    );
    assert!(
        !candidates_of(&body).contains(&json!("env.broken")),
        "从未成功的对象必须出局"
    );
}

/// 已固化覆盖反馈：已发布且活跃复用的模板被降权；已发布但被绕过的模板保留曝光并标 `covered_bypassed`。
#[tokio::test]
async fn coverage_tracks_published_active_vs_bypassed_and_draft_templates() {
    let h = harness();
    // 1. 注册并发布两个模板，一个有活跃 template_run，另一个无人调用（被绕过）。
    let make_tpl = |id: &str, table: &str| {
        json!({
            "template": {
                "template_id": id,
                "group": "db.read.core",
                "risk": "read",
                "description": id,
                "sql": format!("SELECT id FROM {table} WHERE day = :day LIMIT 10"),
                "target": {"upstream": SQL_UPSTREAM.0, "tool": SQL_UPSTREAM.1},
                "params": [{"name": "day", "type": "string", "required": true}]
            }
        })
    };
    for (id, table, publish_it) in [
        ("env.active_tpl", "env.active_table", true),
        ("env.bypassed_tpl", "env.bypassed_table", true),
        ("env.draft_tpl", "env.draft_table", false),
    ] {
        h.store
            .register(id, "template", "db.read.core", "read", make_tpl(id, table))
            .expect("register");
        if publish_it {
            h.store.submit_for_review(id, "alice").expect("submit");
            h.store
                .promote_to_published(id, "ap-1", "bob")
                .expect("publish");
        }
    }
    // 给 active_tpl 写入足够的 template_run（表示模板已被稳定复用）。
    for minutes in [50, 40, 30, 20] {
        template_run(
            &h.audit,
            "env.active_tpl",
            minutes,
            "s-tpl",
            "ok",
            "miss",
            Some(120),
        );
    }
    // 三张表在窗口内都有跨天上游调用。
    for table in ["env.active_table", "env.bypassed_table", "env.draft_table"] {
        for day in [2, 1, 0] {
            upstream_call(
                &h.audit,
                day * 24 * 60 + 10,
                "tok-a",
                "ok",
                sql_day(table, &format!("2026-12-0{}", day + 1)),
                SQL_UPSTREAM.0,
                SQL_UPSTREAM.1,
            );
        }
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bypassed = find_candidate(&body, "env.bypassed_table");
    let draft = find_candidate(&body, "env.draft_table");
    let active = find_candidate(&body, "env.active_table");

    assert_eq!(bypassed["coverage"]["status"], json!("covered_bypassed"));
    assert_eq!(
        bypassed["coverage"]["templates"],
        json!(["env.bypassed_tpl"])
    );
    assert!(has_signal(bypassed, "covered_bypassed"));

    assert_eq!(draft["coverage"]["status"], json!("draft_exists"));
    assert_eq!(draft["coverage"]["templates"], json!(["env.draft_tpl"]));
    assert!(has_signal(draft, "draft_exists"));

    assert_eq!(active["coverage"]["status"], json!("covered_active"));
    assert_eq!(active["coverage"]["template_calls"], json!(4));
    assert!(has_signal(active, "covered_active"));
    assert!(
        bypassed["score"].as_f64().unwrap() > active["score"].as_f64().unwrap(),
        "被绕过的模板对象优先级应高于已被正常覆盖的对象"
    );
}

/// 广度规则：不同令牌访问同一对象获得加分并封顶 6.0。
#[tokio::test]
async fn distinct_tokens_add_a_small_capped_bonus() {
    let h = harness();
    for (token, minutes) in [("tok-a", 50), ("tok-a", 49), ("tok-b", 40), ("tok-b", 39)] {
        upstream_call(
            &h.audit,
            minutes,
            token,
            "ok",
            sql("env.shared"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    for minutes in [20, 19, 18, 17] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            sql("env.single"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    for (index, token) in ["tok-1", "tok-2", "tok-3", "tok-4", "tok-5"]
        .into_iter()
        .enumerate()
    {
        let base = 80 - index as i64 * 5;
        for minutes in [base, base - 1] {
            upstream_call(
                &h.audit,
                minutes,
                token,
                "ok",
                sql("env.crowded"),
                SQL_UPSTREAM.0,
                SQL_UPSTREAM.1,
            );
        }
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        candidates_of(&body),
        vec![
            json!("env.crowded"),
            json!("env.shared"),
            json!("env.single")
        ]
    );

    let shared = find_candidate(&body, "env.shared");
    assert_eq!(shared["distinct_tokens"], json!(2));
    assert_eq!(shared["breakdown"]["breadth"], json!(2.0));
    assert!(has_signal(shared, "multi_token"));

    let crowded = find_candidate(&body, "env.crowded");
    assert_eq!(crowded["distinct_tokens"], json!(5));
    assert_eq!(crowded["breakdown"]["breadth"], json!(6.0));
}

/// 接口、文件与无对象工具按对象聚合；非 SQL 族标 `actionable=false` 与 `non_sql_manual`。
#[tokio::test]
async fn subjects_group_by_object_not_by_condition() {
    let h = harness();
    for (index, minutes) in [30, 29, 28].into_iter().enumerate() {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            json!({"url": format!("https://api.example.com/orders?page={}", index + 1)}),
            "crm",
            "http_get",
        );
    }
    for minutes in [20, 19] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            json!({"path": "/data/exports/orders.csv"}),
            "fs",
            "read_file",
        );
    }
    for minutes in [10, 9] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            json!({}),
            "crm",
            "list_database",
        );
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let http = find_candidate(&body, "api.example.com/orders");
    let file = find_candidate(&body, "/data/exports/orders.csv");
    let tool = find_candidate(&body, "crm/list_database");
    assert_eq!(http["family"], json!("http"));
    assert_eq!(file["family"], json!("file"));
    assert_eq!(tool["family"], json!("tool"));
    for non_sql in [http, file, tool] {
        assert_eq!(non_sql["actionable"], json!(false));
        assert!(has_signal(non_sql, "non_sql_manual"));
    }
}

/// 窗口/条数夹紧与未知参数拒绝：与统计台账同一口径。
#[tokio::test]
async fn window_and_limit_are_clamped() {
    let h = harness();
    for minutes in [50, 49, 48] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-a",
            "ok",
            sql("env.orders"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }
    for minutes in [40, 39] {
        upstream_call(
            &h.audit,
            minutes,
            "tok-b",
            "ok",
            sql("env.payments"),
            SQL_UPSTREAM.0,
            SQL_UPSTREAM.1,
        );
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates?window_days=0")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["window"]["days"], json!(1), "下界夹紧到 1");

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates?window_days=999")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["window"]["days"], json!(30), "上界夹紧到 30");

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates?limit=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["candidates"].as_array().expect("candidates").len(), 1);
    assert_eq!(body["truncated"], json!(true), "超过 limit 必须标记截断");
    assert_eq!(body["candidates"][0]["subject"], json!("env.orders"));

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates?bogus=1")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], json!("MCP_FILTER_UNSUPPORTED"));
}

/// 管理台自己的调用（`surface="admin"`）不得进入候选。
#[tokio::test]
async fn platform_surface_events_are_excluded() {
    let h = harness();
    for minutes in [10, 9, 8] {
        append_admin_event(
            &h.audit,
            "tool_call",
            minutes,
            "s-admin",
            json!({
                "object_type": "tool",
                "object_id": "ch__query",
                "action": "call",
                "outcome": "ok",
                "data": {
                    "arguments": {"sql": "SELECT id FROM env.admin_echo LIMIT 10"},
                    "upstream_id": "ch",
                    "upstream_tool": "query",
                    "elapsed_ms": 1
                }
            }),
        );
    }

    let (status, body) = call(&h.app, Req::get("/admin/tools/candidates")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["candidates"], json!([]));
}
