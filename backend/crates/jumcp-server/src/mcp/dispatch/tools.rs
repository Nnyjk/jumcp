//! `tools/list` 的可见性投影与 `tools/call` 的分派路由。

use super::*;

impl McpServer {
    pub(super) async fn handle_tools_list(
        &self,
        id: &Value,
        scope: &EffectiveScope,
        actor: &Actor,
    ) -> Value {
        let view = match self.catalog_view(scope).await {
            Ok(view) => view,
            Err(e) => return err_tool(id, &e),
        };
        // 常驻 = basic 组放行的内置工具 + admin 组放行维护工具 + 全部上游工具
        //（truncate 时保留它们；上游工具本身就是 router 的主能力，不能被预算裁掉）。
        let is_resident = |tool: &Value| {
            if tool.get("source").and_then(|s| s.as_str()) == Some(crate::catalog::SOURCE_UPSTREAM)
            {
                return true;
            }
            let Some(name) = tool.get("name").and_then(|n| n.as_str()) else {
                return false;
            };
            if crate::discovery::basic_enabled(scope)
                && crate::service::RESIDENT_TOOL_NAMES.contains(&name)
            {
                return true;
            }
            crate::discovery::admin_enabled(scope)
                && crate::service::ADMIN_TOOL_NAMES.contains(&name)
        };
        // catalog_view 已按可见集拼好常驻 + 上游 + 平铺定义，无需二次过滤（二次过滤会再查一遍 store）。
        let kept = &view.tools;
        // 常驻项（内置 + 上游）与平铺项分开计量：常驻项是"初始调用 → 审计 → 提取模板"
        // 链路的入口，不能被可选的平铺项挤出；平铺项装不下时回退收缩形态。
        let resident_only: Vec<Value> = kept.iter().filter(|t| is_resident(t)).cloned().collect();
        let dropped: Vec<String> = kept
            .iter()
            .filter(|t| !is_resident(t))
            .filter_map(|t| t.get("group").and_then(|g| g.as_str()).map(String::from))
            .collect();
        // 组索引本身也计入常驻预算。
        let index_tokens = estimate_tokens(&json!(view.groups));
        let base = self.service.resident_tokens(&resident_only) + index_tokens;
        let full = self.service.resident_tokens(kept) + index_tokens;
        // 常驻项自己就超预算：按溢出策略处理（fail 报错 / truncate 回退收缩）。
        if let Err(mut e) = self.service.check_resident(base, scope.budget) {
            // 平铺是主动选择，超预算时必须告诉调用方"关掉平铺"而不是只报预算不足。
            if view.flattened
                && let Some(obj) = e.data.as_object_mut()
            {
                obj.insert("flattened_count".into(), json!(view.flattened_count));
                obj.insert("flatten_threshold".into(), json!(view.flatten_threshold));
                obj.insert(
                    "suggestions".into(),
                    json!([
                        "设置 JUMCP_MCP_FLATTEN_THRESHOLD=0 关闭平铺，改用 search_capabilities 按需发现",
                        "缩小 X-MCP-Tool-Groups 以减少可见能力数"
                    ]),
                );
            }
            return self.reject(
                id,
                actor,
                &e,
                json!({
                    "tool": "tools/list",
                    "resident_tokens": base,
                    "flattened": view.flattened
                }),
            );
        }
        // 常驻项装得下；平铺项超预算（fail 或 truncate）一律回退收缩形态，
        // 不能因为模板/托管工具装不下而让整个 tools/list 失败。
        let over_flat = match self.service.check_resident(full, scope.budget) {
            Ok(result) => result.detail.get("truncated").is_some(),
            Err(_) => full > base,
        };
        if over_flat {
            return self.respond_collapsed_tools(id, actor, &view, resident_only, dropped, base);
        }
        if let Err(e) = self.service.audit_event(
            "tools_list_served",
            audit_data(
                audit_base("catalog", "tools", "list_tools", "ok"),
                json!({
                    "tools": names(kept),
                    "resident_tokens": full,
                    "flattened": view.flattened,
                    "flattened_count": view.flattened_count
                }),
            ),
            actor,
        ) {
            return err_tool(id, &e);
        }
        ok(
            id,
            json!({
                "tools": kept,
                "groups": view.groups,
                "token_estimate": full,
                "truncated": false,
                "flattened": view.flattened,
                "flattened_count": view.flattened_count
            }),
        )
    }

    /// 收缩形态响应：只回常驻项（内置 + 上游）并显式回显被裁掉的平铺能力组。
    ///
    /// `truncate` 策略与 fail 策略下"平铺项超预算"都走这里：上游基础工具是闭环入口，
    /// 不能因为可选平铺项装不下而整单失败。
    fn respond_collapsed_tools(
        &self,
        id: &Value,
        actor: &Actor,
        view: &CatalogView,
        resident_only: Vec<Value>,
        dropped: Vec<String>,
        spent: i64,
    ) -> Value {
        if let Err(e) = self.service.audit_event(
            "tools_list_served",
            audit_data(
                audit_base("catalog", "tools", "list_tools", "summary"),
                json!({
                    "tools": names(&resident_only),
                    "resident_tokens": spent,
                    "truncated": true,
                    "dropped_groups": dropped,
                    "flattened": false
                }),
            ),
            actor,
        ) {
            return err_tool(id, &e);
        }
        ok(
            id,
            json!({
                "tools": resident_only,
                "groups": view.groups,
                "truncated": true,
                "dropped_groups": dropped,
                "budget_spent": spent,
                "token_estimate": spent,
                "flattened": false
            }),
        )
    }

    pub(super) async fn handle_tools_call(
        &self,
        id: &Value,
        params: &Value,
        scope: &jumcp_core::entry::EffectiveScope,
        actor: &Actor,
    ) -> Value {
        let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        // 内置工具的调用门禁按组判定：常驻工具要 basic 组，admin_* 要 admin 组；
        // 组不在 scope 内时与"工具不存在"同构（`authorize_admin` 仍是 admin_* 的第二道门）。
        let allowed = if crate::service::RESIDENT_TOOL_NAMES.contains(&name) {
            crate::discovery::basic_enabled(scope)
        } else if crate::service::ADMIN_TOOL_NAMES.contains(&name) {
            crate::discovery::admin_enabled(scope)
        } else {
            true
        };
        if !allowed {
            let e = McpError::new("MCP_CAPABILITY_NOT_FOUND", json!({"tool": name}));
            // 走 `reject_tool_call` 而不是 `reject`：被组挡下的调用也要进工具台账与
            // policy_decision，否则"探到不该探的工具"在统计里完全不可见。
            return self.reject_tool_call(
                id,
                actor,
                &e,
                name,
                json!({"tool": name, "surface": "mcp/builtin-groups", "arguments": args}),
            );
        }
        match name {
            "search_capabilities" => {
                let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("");
                let kind = args.get("kind").and_then(|k| k.as_str());
                let group = args.get("group").and_then(|g| g.as_str());
                let category = args.get("category").and_then(|c| c.as_str());
                let limit = args
                    .get("limit")
                    .and_then(|l| l.as_u64())
                    .unwrap_or(8)
                    .min(50) as usize;
                let hits = {
                    let visible = match self
                        .service
                        .visible_capabilities_with_upstreams(scope)
                        .await
                    {
                        Ok(v) => v,
                        Err(e) => return err_tool(id, &e),
                    };
                    catalog::search(&visible, query, kind, group, category, limit)
                };
                let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
                if let Err(e) = self.service.audit_event(
                    "capability_search",
                    audit_data(
                        audit_base("catalog", "catalog", "search", "ok"),
                        json!({
                            "query": query,
                            "kind": kind,
                            "group": group,
                            "category": category,
                            "limit": limit,
                            "returned_ids": ids
                        }),
                    ),
                    actor,
                ) {
                    return err_tool(id, &e);
                }
                let hits: Vec<Value> = hits
                    .iter()
                    .map(|h| {
                        json!({
                            "id": h.id,
                            "kind": h.kind,
                            "group": h.group,
                            "category": h.category,
                            "one_line": h.one_line,
                            "param_summary": h.param_summary,
                            "token_cost": h.token_cost,
                            "score": h.score,
                            "matched_terms": h.matched_terms,
                            "tags": h.tags
                        })
                    })
                    .collect();
                // 结构化结果必须是对象（`structuredContent` 的规范形状），命中列表挂在 `results`。
                tool_result(id, json!({"results": hits}), false)
            }
            "describe_capability" => {
                let cap_id = args
                    .get("capability_id")
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                let visible = match self
                    .service
                    .visible_capabilities_with_upstreams(scope)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => return err_tool(id, &e),
                };
                let Some(cap) = catalog::find(&visible, cap_id) else {
                    // 不可见与不存在同构。
                    return err_tool(
                        id,
                        &McpError::new(
                            "MCP_CAPABILITY_NOT_FOUND",
                            json!({"capability_id": cap_id}),
                        ),
                    );
                };
                let cost = estimate_tokens(&cap.params_schema);
                let key = crate::service::session_key(actor);
                // 预算查询本身失败是存储/锁错误，必须原样上抛：把它当"预算耗尽"
                // 会把治理面的坏状态伪装成用量问题，调用方永远查不到根因。
                let budget = match self.service.check_schema(&key, cost, scope.budget) {
                    Ok(result) => result,
                    Err(e) => return err_tool(id, &e),
                };
                if !budget.allowed {
                    let e = McpError::new(
                        "MCP_CONTEXT_BUDGET_EXHAUSTED",
                        json!({"capability_id": cap_id, "incoming_tokens": cost}),
                    );
                    return self.reject(id, actor, &e, json!({"tool": "describe_capability"}));
                }
                if let Err(e) = self.service.record_schema(&key, cost) {
                    return err_tool(id, &e);
                }
                if let Err(e) = self.service.audit_event(
                    "capability_describe",
                    audit_data(
                        audit_base("capability", cap_id, "describe", "ok"),
                        json!({"schema_tokens": cost}),
                    ),
                    actor,
                ) {
                    return err_tool(id, &e);
                }
                tool_result(
                    id,
                    json!({
                        "id": cap.id,
                        "kind": cap.kind,
                        "group": cap.group,
                        "risk": cap.risk,
                        "one_line": cap.one_line,
                        "params_schema": cap.params_schema,
                        "source": cap.source,
                        "category": cap.category,
                        // schema 成本仍随结果回显：它是本次调用计入会话预算的量。
                        "schema_tokens": cost
                    }),
                    false,
                )
            }
            "list_groups" => {
                let visible = match self
                    .service
                    .visible_capabilities_with_upstreams(scope)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => return err_tool(id, &e),
                };
                let counts = catalog::group_counts(&visible);
                // 结构化结果必须是对象：组索引挂在 `groups` 下，条目字段不变。
                tool_result(id, json!({"groups": counts}), false)
            }
            // 模板执行臂：唯一的内置取数通道（SQL 来自注册表，不是 agent 拼的）。
            "db_run_template" => self.tool_db_run_template(id, &args, scope, actor).await,
            // 维护通道：可见性与调用权都由服务端 scope 判定（客户端是否看过清单不影响结果）。
            "admin_register_template"
            | "admin_review_queue"
            | "admin_audit_queries"
            | "admin_tool_candidates"
            | "admin_set_visibility"
            | "admin_publish_capability" => {
                // 拒绝路径（未授权）也走同一个收尾，管理台才能看到维护工具的失败计数。
                let result = if let Some(denied) = self.authorize_admin(id, actor, scope, name) {
                    denied
                } else {
                    match name {
                        "admin_register_template" => self.admin_register_template(id, &args, actor),
                        "admin_review_queue" => self.admin_review_queue(id, actor),
                        "admin_audit_queries" => self.admin_audit_queries(id, &args, actor),
                        "admin_tool_candidates" => self.admin_tool_candidates(id, &args, actor),
                        "admin_publish_capability" => {
                            self.admin_publish_capability(id, &args, actor)
                        }
                        // 分支已由上方 match 收窄到六个 id，这里只可能是 set_visibility。
                        _ => self.admin_set_visibility(id, &args, actor),
                    }
                };
                self.finish_admin_call(id, name, &args, result, actor)
            }
            _ => {
                // 模板 id 使用点号命名空间；对模型暴露的直接工具名把点号归一成 `-`。
                // 原始点号名与归一化名都走同一执行臂，版本钉住、参数校验、结果缓存与
                // template_run 审计不会出现第二套口径；解析不到才转发给上游。
                match self.resolve_direct_template(scope, name) {
                    Ok(Some(template_id)) => {
                        let direct = json!({"template_id": template_id, "params": args});
                        return self.tool_db_run_template(id, &direct, scope, actor).await;
                    }
                    Ok(None) => {}
                    Err(e) => return err_tool(id, &e),
                }
                self.tool_upstream(id, name, &args, scope, actor)
                    .await
                    .unwrap_or_else(|| rpc_error(id, -32602, "Unknown tool", json!({"tool": name})))
            }
        }
    }
}
