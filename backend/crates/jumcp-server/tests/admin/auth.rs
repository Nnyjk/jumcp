use crate::support::*;
use axum::http::StatusCode;
use jumcp_core::audit::AuditLog;
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn missing_session_is_401_and_not_audited() {
    let h = harness();
    let (status, body) = call(&h.app, Req::get("/admin/review-queue").without_token()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], json!("MCP_UNAUTHORIZED"));
    let events = h
        .audit
        .query(Some(&json!({"event_type": "policy_decision"})))
        .expect("query");
    assert!(
        events.is_empty(),
        "未认证的 401 不应写审计（否则匿名探测放大审计写入）: {events:?}"
    );
}

#[tokio::test]
async fn wrong_token_is_401() {
    let h = harness();
    let (status, body) = call(&h.app, Req::get("/admin/review-queue").with_token("nope")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], json!("MCP_UNAUTHORIZED"));
}

#[tokio::test]
async fn health_does_not_require_token() {
    let h = harness();
    let (status, body) = call(&h.app, Req::get("/health").without_token()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("ok"));
    assert_eq!(body["audit_chain"], json!("valid"));
    // 路由层不持有数据库连接：健康面不得再出现任何数据源声明。
    assert!(
        body.get("datasources").is_none() && body.get("datasource").is_none(),
        "health 不应再暴露 datasources: {body}"
    );
}

#[tokio::test]
async fn health_reports_tampered_chain_but_stays_200() {
    let path = std::env::temp_dir().join("jumcp-admin-tampered.sqlite3");
    let _ = std::fs::remove_file(&path);
    let log = Arc::new(AuditLog::open(path.to_str().expect("path")).expect("audit"));
    log.append(audit_event("tool_call")).expect("append");
    log.append(audit_event("tool_call")).expect("append");
    // 模拟字节级篡改：绕过 trigger 改一行 payload（真实攻击者同样只能这样改）。
    {
        let conn = rusqlite::Connection::open(&path).expect("raw");
        conn.execute("DROP TRIGGER trg_audit_no_update", [])
            .expect("drop");
        conn.execute(
            "UPDATE audit_events SET payload='{\"forged\":1}' WHERE rowid=1",
            [],
        )
        .expect("tamper");
    }
    let h = harness_with_audit(log);
    let (status, body) = call(&h.app, Req::get("/health").without_token()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("ok"));
    assert_eq!(body["audit_chain"], json!("tampered"));
    assert!(body["audit_chain_detail"].as_str().is_some());
    let _ = std::fs::remove_file(&path);
}

/// `/health` 的链判定走 60 秒缓存（未认证探针不能触发全表重算）；即时校验走管理面端点。
#[tokio::test]
async fn health_chain_verdict_is_cached_and_admin_verify_recomputes() {
    let path = std::env::temp_dir().join("jumcp-admin-chain-cache.sqlite3");
    let _ = std::fs::remove_file(&path);
    let log = Arc::new(AuditLog::open(path.to_str().expect("path")).expect("audit"));
    log.append(audit_event("tool_call")).expect("append");
    log.append(audit_event("tool_call")).expect("append");
    let h = harness_with_audit(log);
    let (_, body) = call(&h.app, Req::get("/health").without_token()).await;
    assert_eq!(body["audit_chain"], json!("valid"));
    // 首次 /health 之后篡改：缓存未过期，探针仍报 valid。
    {
        let conn = rusqlite::Connection::open(&path).expect("raw");
        conn.execute("DROP TRIGGER trg_audit_no_update", [])
            .expect("drop");
        conn.execute(
            "UPDATE audit_events SET payload='{\"forged\":1}' WHERE rowid=1",
            [],
        )
        .expect("tamper");
    }
    let (_, body) = call(&h.app, Req::get("/health").without_token()).await;
    assert_eq!(body["audit_chain"], json!("valid"), "60 秒内应复用缓存");
    // 管理面即时校验不受缓存影响，并回填缓存供下一次探针使用。
    let (status, body) = call(&h.app, Req::get("/admin/audit/verify")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["audit_chain"], json!("tampered"));
    assert!(body["audit_chain_detail"].as_str().is_some());
    let (_, body) = call(&h.app, Req::get("/health").without_token()).await;
    assert_eq!(body["audit_chain"], json!("tampered"));
    let _ = std::fs::remove_file(&path);
}
