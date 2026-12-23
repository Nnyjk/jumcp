use crate::support::*;
use axum::http::StatusCode;
use jumcp_core::budget::OverflowPolicy;
use serde_json::json;

#[tokio::test]
async fn settings_get_put_and_take_effect() {
    let h = harness();
    let (status, body) = call(&h.app, Req::get("/admin/settings")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["defaults"]["resident_limit"], json!(2000));
    assert_eq!(body["defaults"]["flatten_threshold"], json!(40));
    assert_eq!(body["defaults"]["budget_overflow"], json!("fail"));
    assert_eq!(body["defaults"]["tenant_budget_cap"], json!(2000));
    assert_eq!(body["effective"]["resident_limit"], json!(2000));
    assert_eq!(body["effective"]["roles"][0]["code"], json!("analyst"));
    assert_eq!(body["effective"]["roles"][0]["default_budget"], json!(2000));
    assert!(body["overrides"]["resident_limit"].is_null());

    let (status, body) = call(
        &h.app,
        Req::put("/admin/settings").body(json!({
            "resident_limit": 4000,
            "flatten_threshold": 0,
            "budget_overflow": "truncate",
            "tenant_budget_cap": 5000,
            "role_budgets": {"analyst": 3000}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["overrides"]["resident_limit"], json!(4000));
    assert_eq!(body["effective"]["resident_limit"], json!(4000));
    assert_eq!(body["effective"]["flatten_threshold"], json!(0));
    assert_eq!(body["effective"]["budget_overflow"], json!("truncate"));
    assert_eq!(body["effective"]["tenant_budget_cap"], json!(5000));
    assert_eq!(body["effective"]["roles"][0]["default_budget"], json!(3000));

    // 运行期读取立即生效，无需重启。
    assert_eq!(h.service.resident_limit().expect("resident limit"), 4000);
    assert_eq!(h.service.flatten_threshold().expect("flatten threshold"), 0);
    assert_eq!(
        h.service.overflow_policy().expect("overflow policy"),
        OverflowPolicy::Truncate
    );
    let policy = h.service.effective_policy().expect("effective policy");
    assert_eq!(policy.tenant_budget_cap, 5000);
    assert_eq!(policy.roles["analyst"].default_budget, 3000);

    // 覆盖写入留痕。
    let events: Vec<_> = h
        .audit
        .query(Some(&json!({"event_type": "admin_change"})))
        .expect("audit query")
        .into_iter()
        .map(|e| e.payload)
        .collect();
    let event = events
        .iter()
        .find(|e| e["object_type"] == json!("settings"))
        .expect("settings_update audit event");
    assert_eq!(event["action"], json!("settings_update"));
    assert_eq!(event["object_id"], json!("runtime"));
    assert!(
        event["changes"]
            .as_array()
            .expect("changes")
            .iter()
            .any(|c| c["field"] == json!("resident_limit"))
    );

    // 清空覆盖 → 回落默认。
    let (status, body) = call(&h.app, Req::put("/admin/settings").body(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["effective"]["resident_limit"], json!(2000));
    assert_eq!(body["effective"]["flatten_threshold"], json!(40));
    assert_eq!(body["effective"]["budget_overflow"], json!("fail"));
    assert_eq!(body["effective"]["tenant_budget_cap"], json!(2000));
    assert_eq!(body["effective"]["roles"][0]["default_budget"], json!(2000));
    assert!(
        h.store
            .runtime_settings()
            .expect("runtime settings")
            .is_empty()
    );
}

#[tokio::test]
async fn settings_put_rejects_invalid_overrides() {
    let h = harness();
    for body in [
        json!({"resident_limit": 799}),
        json!({"flatten_threshold": -1}),
        json!({"budget_overflow": "sometimes"}),
        json!({"tenant_budget_cap": 700}),
        json!({"role_budgets": {"analyst": 799}}),
        json!({"role_budgets": {"ghost": 1000}}),
    ] {
        let (status, resp) = call(&h.app, Req::put("/admin/settings").body(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
        assert_eq!(resp["error"]["code"], json!("MCP_VALIDATION_ERROR"));
    }
    assert!(
        h.store
            .runtime_settings()
            .expect("runtime settings")
            .is_empty()
    );
}

#[tokio::test]
async fn settings_requires_session_and_same_origin() {
    let h = harness();
    let (status, _) = call(&h.app, Req::get("/admin/settings").without_token()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let cookie = format!("jumcp_session={ALICE_TOKEN}");
    let (status, resp) = send(
        &h.app,
        "PUT",
        "/admin/settings",
        None,
        &[("cookie", cookie.as_str()), ("host", "localhost")],
        Some(json!({"resident_limit": 4000})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{resp}");
    assert_eq!(resp["error"]["code"], json!("MCP_FORBIDDEN"));
}
