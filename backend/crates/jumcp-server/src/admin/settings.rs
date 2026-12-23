use super::*;
use jumcp_core::budget::OverflowPolicy;

/// 运行期配置视图：默认值（env / policy.toml）、覆盖值、实际生效值。
fn settings_view(state: &AdminState) -> Result<Value, McpError> {
    let overrides = state.store.runtime_settings()?;
    let effective_policy = state.service.effective_policy()?;
    let roles = |policy: &jumcp_core::config::TenantPolicy| {
        let mut codes: Vec<&String> = policy.roles.keys().collect();
        codes.sort();
        codes
            .into_iter()
            .map(|code| {
                let def = &policy.roles[code];
                json!({"code": code, "name": def.name, "default_budget": def.default_budget})
            })
            .collect::<Vec<_>>()
    };
    let overflow = |value: OverflowPolicy| match value {
        OverflowPolicy::Truncate => "truncate",
        OverflowPolicy::Fail => "fail",
    };
    Ok(json!({
        "defaults": {
            "resident_limit": state.service.settings.resident_limit,
            "flatten_threshold": state.service.settings.flatten_threshold,
            "budget_overflow": state.service.settings.budget_overflow,
            "tenant_budget_cap": state.service.settings.policy.tenant_budget_cap,
            "roles": roles(&state.service.settings.policy)
        },
        "overrides": overrides,
        "effective": {
            "resident_limit": state.service.effective_resident_limit(&overrides),
            "flatten_threshold": state.service.effective_flatten_threshold(&overrides),
            "budget_overflow": overflow(state.service.effective_overflow_policy(&overrides)),
            "tenant_budget_cap": effective_policy.tenant_budget_cap,
            "roles": roles(&effective_policy)
        }
    }))
}

/// `GET /admin/settings`：返回默认值、覆盖值与生效值，管理台据此渲染系统设置页。
pub(super) async fn get_settings(State(state): State<AdminState>) -> Result<Json<Value>, ApiError> {
    let actor = admin_actor("");
    settings_view(&state)
        .map(Json)
        .map_err(|e| reject(&state, &actor, e, json!({"surface": "admin/settings"})))
}

/// `PUT /admin/settings`：全量替换运行期覆盖（字段缺省或 null 即回落默认）。
///
/// 校验口径与启动配置一致；写入后下一次 MCP 请求即生效，无需重启。
pub(super) async fn update_settings(
    State(state): State<AdminState>,
    Extension(auth): Extension<AuthenticatedAdmin>,
    headers: HeaderMap,
    Json(body): Json<jumcp_core::config::RuntimeSettings>,
) -> Result<Json<Value>, ApiError> {
    const SURFACE: &str = "admin/settings/update";
    let actor = actor_of(&auth, &headers)
        .map_err(|e| reject(&state, &admin_actor(""), e, json!({"surface": SURFACE})))?;
    require_audit(&state, &actor, SURFACE)?;
    body.validate(&state.service.settings.policy)
        .map_err(|message| {
            reject(
                &state,
                &actor,
                McpError::validation(message),
                json!({"surface": SURFACE}),
            )
        })?;
    state
        .store
        .set_runtime_settings(&body, &actor)
        .map_err(|e| reject(&state, &actor, e, json!({"surface": SURFACE})))?;
    settings_view(&state)
        .map(Json)
        .map_err(|e| reject(&state, &actor, e, json!({"surface": SURFACE})))
}
