# 审计开放化：当前契约

本文件记录**当前实现**的审计事件契约、管理面接口字段与统计口径。字段名与取值以代码为准；库中旧格式事件按「旧行边界」处理，不参与本契约。

## 1. 事件信封

```
{ event_id, ts, tenant, actor{type,id,role}, session_id,
  event_type, payload, prev_hash, hash, surface }
```

| 字段 | 说明 |
|---|---|
| `event_id` | 32 位无连字符 UUID，追加时生成 |
| `ts` | RFC3339，UTC，小数位由 chrono `to_rfc3339` 自动裁到毫秒/微秒/纳秒；管理台按本地时区显示 `YYYY-MM-DD HH:mm:ss`（到秒，不标注 UTC 偏移），完整值保留在 `title` 与详情，排序仍按 RFC3339 |
| `actor` | `type`∈{`admin`,`agent`}，`id` 为凭证派生主体（admin 由管理员账号的 `username` 派生，agent 由数据库 access token 的 `caller` 派生），`role` 为角色名。可选键 `token_id`（数据库 token id）与 `source`（MCP token 配置的 `source` / 管理面固定 `admin-api`）只在有值时出现；stdio 与管理员账号都不写 `token_id`。未认证失败会留下 `id` 为空串的记录 |
| `event_type` | 闭集：`tools_list_served`、`capability_search`、`capability_describe`、`tool_call`、`template_run`、`policy_decision`、`admin_change` |
| `prev_hash` / `hash` | 哈希链；`hash = sha256(canonical(envelope 去 hash) + prev_hash)`，SHA-256 64 位小写 hex。首条 `prev_hash` 为空串 |
| `surface` | 事件来自哪个面：`admin` / `mcp`（旧行为空串）。**由 `actor.type` 派生**（`admin` → `admin`，其余 → `mcp`），不是调用点传参；**不参与哈希**，因此加列/改口径都不会让历史链失效 |

`session_id` 只存在于信封与数据库列，不进入业务载荷；当前实现固定为 `default`（旧格式事件该值为空串）。

## 2. payload 的 14 个键

所有 `event_type` 共用同一骨架，缺省值一律 `null` / `[]` / `{}`：

| 键 | 类型 | 语义 |
|---|---|---|
| `schema_version` | int，固定 `1` | **载荷结构版本**，只随 14 键骨架变化 |
| `object_type` | string | 事件作用的对象类别（见 §3） |
| `object_id` | string | 对象标识：能力 id / 组名 / 工具名 / 模板 id；`catalog` 类事件的 `object_id` 为 `catalog`（检索）或 `tools`（下发）；策略拒绝无法判定对象时为 `request` |
| `action` | string | 发生的动作（见 §3）。字符串，无代码级闭集校验，但 `admin_change` 要求非空 |
| `outcome` | string | `ok` / `error` / `denied` / `summary` |
| `error_code` | string \| null | 失败或拒绝时的错误码（如 `MCP_CAPABILITY_NOT_FOUND`） |
| `error_message` | string \| null | 人类可读错误信息 |
| `from_status` | string \| null | 生命周期迁移前状态；无状态对象为 `null` |
| `to_status` | string \| null | 迁移后状态 |
| `changes` | array | 字段级真实前后值 `[{field, before, after}]`；无变化为 `[]` |
| `approval` | object \| null | 审批引用（两种来源，见 §5） |
| `reason` | string \| null | 退回等动作的说明 |
| `correlation_id` | string \| null | 关联事件 id：`policy_decision` 指向同一次失败先写入的 `tool_call.event_id` |
| `data` | object | 事件专属明细（入参、脚本、token、哈希、版本等） |

### 2.1 `schema_version` 与 `data.version`

- `schema_version`：**载荷结构**版本，固定在 payload 顶层，当前恒为 `1`。它与能力/模板自身版本无关，也不随业务版本变化。
- `data.version`：**业务版本**，即能力/模板的 `version`（注册表版本号）。每次定义修订或发布时 +1。
- 命名按用途区分：结构版本叫 `schema_version`，业务版本叫 `data.version`；不要用前者判断业务版本。

### 2.2 `admin_change` 的必填约束

`admin_change` 写入时强制 `object_type`、`object_id`、`action`、`outcome` 四者非空，缺失直接拒绝写入（不会落一条半成品事件）。

registry 写操作（令牌、上游、管理组、暴露矩阵、能力生命周期）在同一事务内先写审计再提交：审计写失败（缺 actor、审计库报错）则整笔回滚并返回 `MCP_AUDIT_ERROR`，业务变更不落库；业务变更失败则不写审计，不留下没有对应变更的记录。幂等空操作（无真实变化）不写审计。

### 2.3 `changes` 的形态

- 值一律是**真实前后值**：新增字段 `before=null`，删除字段 `after=null`，不做字符串化。
- 能力定义修订（`create` / `update_definition`）：按 `definition` **递归展开对象为点路径**生成，例如 `template.description`、`template.constraints.auto_limit`；数组与标量是叶子，给完整 `before`/`after`。新增字段 `before=null`，删除字段 `after=null`。递归深度上限 6 段，超过上限的子树整体作为一行（`field` 为当前点路径）。`create` 相当于与 `{}` 比较，同样逐字段展开，不输出整份 `template` 对象。
- 组变更：固定字段 `priority`、`min_budget`、`roles`。
- 状态迁移：`[{field:"status", before:"draft", after:"review"}]`。
- 可见性：`discoverable` / `callable` 两项。
- 下架：`status`、`successor_id`、`discoverable`、`callable`。

### 2.4 `data` 的键随 action 变化

| action | `data` 键 |
|---|---|
| `create` | `definition_hash_before`(null)、`definition_hash_after`、`version` |
| `submit` | `definition_hash_before`、`definition_hash_after`、`version`、`submitted_by` |
| `publish` | `definition_hash_before`、`definition_hash_after`、`version` |
| `update_definition` | `definition_hash_before`、`definition_hash_after`、`version` |
| `visibility` | `definition_hash_before`、`definition_hash_after`、`version` |
| `deprecate` | `definition_hash_before`、`definition_hash_after`、`version` |
| `reject` | `definition_hash_before`、`definition_hash_after`、`version` |
| `group_create` / `group_update` / `group_delete` | `group{name,priority,min_budget,roles}` |
| `group_upstreams`（`object_type="group"`） | `group`、`upstream_count`；`changes` 每项 `{field:"upstream", upstream, before, after}`（`null` = 没有该授予） |
| `group_tool_rules`（`object_type="group"`） | `group`、`upstream_id`、`tool_count`；`changes` 每项 `{field:"tool_rule", tool, before, after}`（`null` = 继承） |
| `create` / `update` / `delete`（`object_type="upstream"`） | `transport`、`category`、`enabled`；由内置包安装时另含 `catalog_id`、`catalog_version` |
| `refresh`（`object_type="upstream"`） | `transport`、`category`、`tool_count`、`status`；失败时事件顶层另有 `error_code`/`error_message` |
| `token_create` | `name`、`role`、`groups`、`source`、`caller`、`expires_at`(null\|string)、`token_prefix`；**绝不含明文 token 或 hash** |
| `token_update` | `name`、`role`、`groups`、`source`、`caller`、`expires_at`(null\|string)、`token_prefix`、`changes`；**绝不含明文 token 或 hash** |
| `token_revoke` | `name`、`role`、`groups`、`source`、`caller`、`token_prefix`、`revoked_at` |
| `token_reissue` | `name`、`role`、`groups`、`source`、`caller`、`token_prefix`（新前缀）；**绝不含明文 token 或 hash** |
| `token_delete` | `name`、`role`、`groups`、`source`、`caller`、`token_prefix`、`status`、`created_at`、`expires_at`(null\|string)、`revoked_at`(null\|string)；**绝不含明文 token 或 hash** |
| `invoke`（tool_call / template_run） | `arguments`、`tokens`、`cache`、`elapsed_ms`、`version`、`row_count`、`truncated`、`summary`、`executed_script`、`sql`、`params`/`bound_params`、`sql_hash`、`sql_bytes`、`params_hash`、错误上下文等，按工具实际返回 |
| `describe` | `schema_tokens` |
| `search` / `list_tools` | 检索词与下发工具列表、常驻预算等 |
| `deny` | `detail{…}`（拒绝上下文，键随原因变化） |

定义哈希三处同源：`definition_hash = sha256(canonical_json(definition))`；`data.definition_hash_before/after` 即变更前后的该值。不涉及定义改写的事件两者相等。

## 3. `object_type` 与 `action`

`object_type` 闭集：`capability`、`group`、`tool`、`template`、`catalog`、`request`、`token`、`upstream`。

| object_type | 典型 action |
|---|---|
| `capability` | `create`、`submit`、`reject`、`publish`、`update_definition`、`visibility`、`deprecate`、`describe` |
| `group` | `group_create`、`group_update`、`group_delete` |
| `token` | `token_create`、`token_revoke`、`token_delete` |
| `tool` | `invoke`（内置工具调用，如 `search_capabilities`） |
| `template` | `invoke`（模板执行） |
| `catalog` | `search`、`list_tools` |
| `request` | `deny`（策略拒绝，`object_id` 为被拒工具/模板/能力 id，均不可判定时用 `request`） |
| `upstream` | `create`、`update`、`delete`、`refresh`、`update_tool_groups`（`object_id` 为上游 id） |

`upstream` 的 `changes` 只含真实变化的字段（env/headers 只输出键与脱敏值，`changed_keys`
指出真正变了的键）；`update_tool_groups` 的每条 `changes` 是
`{field:"tool_group", tool:<原始工具名>, before:<原组或 null>, after:<"basic" 或 null>}`。
上游调用本身不走 `admin_change`：它是 `object_type="tool"`、`action="call"` 的 `tool_call`，
`object_id` 为暴露名 `<server_id>__<tool>`。

`action` 与 `object_type` 的组合决定 `changes`/`data` 的形状，消费方应按 `action` 分支。

## 4. 关联：`correlation_id`

执行前被拒绝的调用会写两条事件，顺序固定：

1. 先写 `tool_call`（或 `template_run`）记录该次失败，`correlation_id=null`；
2. 再写 `policy_decision`，其 `correlation_id` 等于上一条的 `event_id`。

`policy_decision` 的 `object_type` 为 `request`、`action=deny`、`outcome=denied`，`object_id` 依次尝试 `detail.object_id` → `detail.tool` → `detail.capability_id` → `detail.template_id` → `detail.filter`，都没有则 `request`。无前置调用的拒绝（如未认证请求）`correlation_id` 为 `null`。

## 5. `approval` 语义

```
approval: { id, source, verified, submitted_by, approved_by, approved_at } | null
```

- `publish` 与已发布定义的 `update_definition` 携带 `approval`；草稿阶段的 `update_definition`、`create`/`submit`/`reject`/`visibility`/`deprecate` 为 `null`。
- 两种来源，按**谁批准**区分：
  - `source="external"`：人走 HTTP 管理面（`POST /admin/capabilities/{id}/publish`、已发布定义的 `PUT .../definition`），必带请求体里的 `approval_id`，缺则 `MCP_APPROVAL_REQUIRED`。`verified=false`——单号真伪不由本系统校验，如实标注；`id` 格式不受约束。
  - `source="agent"`：admin agent 走 MCP `admin_publish_capability`。`verified=true`——批准人身份不是自述，而是已鉴权的 agent token（`access_tokens` 查表 + 常量时间比较）派生出的身份。`id` 由服务端生成 `agent:<actor_id>:<rfc3339>`，或由调用方在 `approval_id` 里给出（仍记 `source="agent"`，因为批准人是 agent）。
- `submitted_by` 取提审时的鉴权派生身份；`approved_by` 取发布或定义修订请求的鉴权派生身份（表单不能自述批准人）。两者如实记录，当前不限制二者相同。
- `admin_publish_capability` 对 `draft` 能力由服务端先提审（提审人 = 当前 agent）再发布，两步都留痕：`submit` 事件的 `approval` 为 `null`，`publish` 事件带上述 `agent` 载荷。

## 6. 审计查询

`GET /admin/audit-events` 与 MCP `admin_audit_queries` 共用同一套过滤与分页：

```
响应: { events[], total, limit, offset, order }
参数: tenant, event_type, event_id, object_type, object_id,
      actor_id, actor_role, token_id, surface, ts_after, ts_before,
      limit, offset, order
```

- `order`∈{`asc`,`desc`}，**默认 `desc`（最新优先）**；响应回显生效值。
- `limit` 默认 50、上限 200（越界夹紧）；`offset` 最小 0。
- `object_type` / `object_id` 由 `json_extract(payload, …)` 匹配，因此**只命中新格式事件**（旧行没有这些键）。
- `token_id` 由 `json_extract(actor_json, '$.token_id')` 匹配，同样只命中带 token 来源的新事件；旧事件与管理面静态 token 事件不被命中。
- `surface`∈{`admin`,`mcp`,`all`}，**默认 `all`**（不插面过滤，历史行 `surface=''` 也可见）：agent 发起的治理写 `admin_change`（注册模板 / 改可见性）落在 `mcp` 面，缺省全量才能从审计里提取高频查询 → 定制化；MCP 鉴权噪音用 `event_type` / `actor_id` 收窄，不由面隐藏。其它取值返回 `MCP_BAD_REQUEST`，`data` 为 `{"field":"surface","value":<原值>,"supported":["admin","mcp","all"]}`。
- `event_type` 不做闭集校验，未知类型返回空集。
- 非法过滤键或非法 `order` 返回 `MCP_FILTER_UNSUPPORTED` / `MCP_BAD_REQUEST`，并写一条 `policy_decision`。

### 6.1 统计口径：平台操作不计入业务统计

管理台每次打开看板都会产生 `tool_call` / `admin_change`，若算进排行，"活跃度"就变成自证。
因此统计类接口**一律排除 `surface="admin"`**：

| 接口 | 口径 |
|---|---|
| `GET /admin/tools/stats`（工作台/工具排行/失败榜） | 只统计 `surface="mcp"` 的 `tool_call` 与 `template_run`；内置工具的台账行仍在（`calls=0`） |
| `GET /admin/tools/{id}/calls`（调用明细） | 同上，排除平台面 |
| `GET /admin/audit-events`（审计查询） | 缺省全量（`surface=all`）；需要单面时用 `surface=admin` / `surface=mcp` 收窄 |

统计排除平台面，是为了让工作台不被自己的刷新刷量；审计查询缺省全量，是为了让 MCP 面的
`tool_call` 与 agent 发起的 `admin_change` 都对平台可见——两处口径独立。`surface_not` 仍是内部过滤键
（统计侧使用），不在 `/admin/audit-events` 的对外过滤契约里。

## 7. 管理面接口

`/health` 与 `/admin/login` 免鉴权；其余 `/admin/*` **只认管理台会话 cookie**（`POST /admin/login` 用账号口令换取），
没有 cookie 或会话无效一律 401 `MCP_UNAUTHORIZED`（不带 Bearer 回落，管理面没有静态令牌）。
cookie 身份的非 GET 请求还要求同源 `Origin`/`Referer`，否则 403 `MCP_FORBIDDEN`（契约见 `docs/mcp-router.md` §9.0–9.1）。

### 7.1 `GET /admin/me`

```
{ id, user_id, role, type }
```

`id` 是当前账号的 `username`，与审计信封 `actor` 同义；`user_id` 是账号主键（32 位 hex，改自己账号时按它定位）；`role` / `type` 固定为 `admin`。管理台用它确认当前操作主体，并把主体写进审批记录与审计。

### 7.1.1 管理员账号

首个管理员由环境变量 `JUMCP_ADMIN_USERNAME` / `JUMCP_ADMIN_PASSWORD`（≥12 位）在空库首次启动时播种，
口令以 Argon2id 哈希落库（`admin_users.password_hash`），不存明文、不回显。

| 方法 | 路径 | 说明 |
|---|---|---|
| `GET` | `/admin/admins` | `{items:[{id,username,state,created_at,updated_at,last_login_at}],total}` |
| `POST` | `/admin/admins` | body `{username,password}` → 201 `{admin:{…}}` |
| `PATCH` | `/admin/admins/{id}` | `username`/`password`/`state`（`active`/`disabled`）任意子集 → 200 `{admin:{…}}`；改口令或禁用会吊销该账号全部会话 |
| `DELETE` | `/admin/admins/{id}` | 204，同时吊销其会话 |

- `username` 3–32 位 `[a-z0-9._-]`，一律转小写存储；口令 ≥12 位。违规 → 400 `MCP_VALIDATION_ERROR`。
- 重名（大小写不敏感）→ 409 `MCP_ADMIN_USER_EXISTS`；未知 id → 404 `MCP_ADMIN_USER_NOT_FOUND`。
- 会让「没有任何 `active` 管理员」的操作 → 409 `MCP_ADMIN_LAST_ACTIVE`；删除自己 → 409 `MCP_ADMIN_SELF_DELETE`。
- 每次增删改写一条 `admin_change`，`payload.action` ∈{`admin.create`,`admin.update`,`admin.delete`}，
  `payload.changes` 只记字段名，**不写口令与哈希**。

### 7.2 `GET /admin/capabilities/{id}`

`id, kind, group, risk, status, discoverable, callable, version, definition_hash, successor_id, last_changed_at, submitted_by, submitted_at, definition, definition_updated_at`。

- `last_changed_at`：**任意**变更（含可见性）的最后时间。
- `submitted_by` / `submitted_at`：最近一次提交审核的主体与时间；未提交过为 `null`。
- `definition_updated_at`：最新版本行的创建时间（定义本身的更新时间），与 `last_changed_at` 分开。
- 无 `updated` 字段；定义更新时间见 `definition_updated_at`，任意变更见 `last_changed_at`。

`GET /admin/capabilities?status=&group=&q=&limit=&offset=` 返回 `{items,total,limit,offset}`，条目字段同上去掉 `definition`/`definition_updated_at`。`status` 可逗号分隔多个值（`draft,review`），非法值返回 400；`q` 匹配 id 与描述（小写包含）。

### 7.3 `GET /admin/capabilities/{id}/versions`

```
{ items:[{ version, definition, definition_hash, status, created_at,
           submitted_by, submitted_at, approved_by, approved_at, approval_id }], total }
```

按 `version` 升序。旧版本行没有审批元数据，这些键**仍然输出，值为 `null`**（不是缺键）；`definition` 与 `definition_hash` 始终可读。

### 7.4 `GET /admin/review-queue`

```
{ items:[{ id, kind, group, risk, status, version, definition_hash,
           submitted_by, submitted_at, last_changed_at }], total }
```

只含 `draft` / `review`。响应无 `limit`/`offset`（队列是全量）。

### 7.5 `GET /admin/tools/stats?window_days=&limit=`

```
{ window:{days,from,to}, truncated, tools:[{
  id, kind, group, lifecycle_status, risk, discoverable, callable,
  version, last_changed_at, source, health,
  calls, success, failure, success_rate, cache_hits, hit_rate, retries,
  avg_response_tokens, p95_response_tokens, max_response_tokens,
  last_call_at, last_outcome, recent_tokens }] }
```

- `lifecycle_status`：注册表生命周期（`draft`/`review`/`published`/`deprecated`）；内置工具恒 `published`，未注册 id 为 `unknown`。`lifecycle_status` 是唯一状态字段（没有 `status`）。
- 调用里出现过但注册表没有的 id 也会成行：`kind=unknown`、`group=""`、`risk`/`discoverable`/`callable` 为 `null`、`source=managed`。
- `risk` / `discoverable` / `callable` / `version` / `last_changed_at` 来自注册表；内置工具为 `read`/`true`/`true`/`null`/`null`。
- `window_days` 默认 7、上限 30；`limit` 默认 200、上限 200。
- `truncated`：窗口内某类审计扫描命中上限（50,000 条）时为 `true`，表示聚合不是全量。
- `p95_response_tokens`：对窗口内 token 样本复制后升序排序，按最近秩法取第 `ceil(0.95 × n)` 个（同值多时取该秩的值），样本为空时为 `null`。`recent_tokens` 仍按时间顺序保留最近 20 个非空样本，两者排序不同。

### 7.5.1 `GET /admin/tools/candidates?window_days=&limit=`

定制化 tool 候选多维度价值评分：把窗口内的 `tool_call` 流水按**调用对象**（SQL 表 / 文件路径 /
接口 `host+path` / 上游工具名）聚合，并对照注册表模板与窗口内 `template_run` 调用量，输出按价值分降序的排名与结构化信号标记。

进程内还有一个**静态审计**定时任务（仅 HTTP 模式；`JUMCP_STATIC_AUDIT_INTERVAL_SECS`，默认 300 秒，0 关闭）：
按固定窗口 7 天、前 20 名预计算同一份报告并缓存在内存。MCP 内置工具 `admin_tool_candidates`
**不传参时直接返回该快照**（`source=scheduled`），审计 agent 一次调用即可拿到排名、多维拆解与推荐样例入参；
传 `window_days` / `limit` 时按参数实时重算（`source=live`）。HTTP 端点始终实时计算，两边共用 `candidates_report`，同一窗口必得同一顺序。

```
{ source: "live"|"scheduled",
  generated_at, scanned_calls,
  window:{days,from,to},
  weights:{...},
  truncated,
  candidates:[{
    subject, family, upstream_id, upstream_tool, score, tier, actionable,
    calls, ok_calls, active_days, longest_segment, refined_calls,
    failures, converged_retries, distinct_tokens,
    dominant_shape_ratio, dominant_shape, distinct_variants,
    avg_elapsed_ms, avg_response_tokens,
    breakdown:{recurrence,refinement,templateability,cost,breadth,
               reliability_penalty,coverage_adjustment},
    signals:[…],
    coverage:{status,templates:[…],template_calls},
    reasons:[…],
    last_call_at, last_outcome, last_arguments, sample_arguments }] }
```

- `source`：`scheduled` 为后台静态审计快照，`live` 为本次调用现扫；`generated_at` 是报告生成时刻。
- `scanned_calls`：窗口内扫到的 `tool_call` 条数（含不入候选的内置工具调用），用于判断快照覆盖面。
- `family`：`sql` / `file` / `http` / `tool`（认不出对象参数时退到上游工具本身）；`actionable` 标识当前是否支持一键固化（SQL 为 `true`）。
- 六维价值模型（权重系数随 `weights` 回显，`breakdown` 给出每项分值）：
  - `recurrence`：跨自然日复现（`active_days`）与按整小时时间衰减的重复成功频次；
  - `refinement`：同令牌在 `segment_gap_seconds`（10 分钟）内的连续调参（单段封顶）与段内“先失败后成功收敛”的试错收益（`converged_retries`）；
  - `templateability`：SQL 族在词法层擦除字面量生成结构骨架（`dominant_shape`），按主结构占比（`dominant_shape_ratio`）与变参数（`distinct_variants`）区分“参数化模板”、“同参缓存”与“随机发散探索”；
  - `cost`：成功调用平均耗时（`avg_elapsed_ms`）与响应 token（`avg_response_tokens`）带来的缓存与整形收益；
  - `breadth`：多令牌访问同一对象的封顶广度加分；
  - `reliability_penalty` / `coverage_adjustment`：未收敛失败扣分；结合注册表模板与窗口内 `template_run` 标注 `uncovered` / `draft_exists` / `covered_bypassed` / `covered_active`，对已稳定复用的对象降权，对已发布但被绕过的对象保留信号提示。
- `tier`：`high` / `medium` / `low`；`signals` 为机器可读标签集合（`recurring`、`one_off_burst`、`parameterizable`、`cacheable_repeat`、`ad_hoc_diverse`、`trial_and_error_converged`、`multi_token`、`high_latency`、`high_token_cost`、`unconverged`、`draft_exists`、`covered_bypassed`、`covered_active`、`non_sql_manual`）。
- `last_call_at` / `last_outcome` / `last_arguments` 保留窗口内最近一次调用原文（含失败）；`sample_arguments` 优先取主结构下最近一次**成功**调用的入参，供草案预填与审计 agent 直接生成模板。
- 从未成功（`ok_calls = 0`）或净分 ≤ 0 的对象不出现；结果按分数降序。
- `truncated`：窗口扫描命中 50,000 条上限，或候选数超过 `limit`。
- `window_days` 默认 7、上限 30；`limit` 默认 200、上限 200。
- `reasons` 是分项证据（哪条规则加/减了多少），审计 agent 不必回查原始流水就能解释排名。

### 7.6 `GET /admin/tools/{id}/calls?window_days=&limit=&offset=`

```
{ id, total, limit, offset, calls:[{
  event_id, ts, event_type, object_type, object_id,
  actor:{id,role,source?,token_id?}, outcome, tokens, cache, elapsed_ms, version,
  error_code, error_message, arguments, executed_script, bound_params }] }
```

- `event_type` 区分 `tool_call` 与 `template_run`（同一能力可能两类都有记录）。
- 错误信息以 `error_code` / `error_message` 呈现（没有 `mcp_code`）。
- 不含 `session_id`（会话只保留在审计信封与库列中）。
- `actor.source` / `actor.token_id` 为可选键：MCP token 调用会带出配置的 `source` 与 token id；管理面/stdio/旧事件没有这两个键（省略，不写 null）。
- `window_days` 默认 30、上限 90；时间倒序，同秒按写入顺序倒排。

### 7.7 `GET /admin/tokens`

```
{ items: [AccessTokenItem], total }
AccessTokenItem = {
  id, name, token_prefix, tenant, role, groups: string[],
  source, caller,
  status: "active" | "revoked" | "expired",
  created_at, created_by, expires_at: string|null,
  last_used_at: string|null, revoked_at: string|null
}
```

- 永远不返回明文 token 或 hash。
- `status` 在读取时计算：`revoked_at` 非空 → `revoked`；否则 `expires_at <= now` → `expired`；否则 `active`。
- 已撤销/已过期记录仍出现在列表里（撤销不删行）；硬删除后的记录不再出现。

### 7.8 `POST /admin/tokens`

```
body: { name, role, groups: string[],
        source, caller, expires_at?: string|null }
201: { token: string, item: AccessTokenItem }   // token 只在这里返回一次
```

校验（任一项失败返回 400 `MCP_VALIDATION_ERROR`）：

- `name` 1..64 字符；`caller` 符合 `^[a-z0-9._-]{2,32}$`；`source` 1..64 且 `^[a-z0-9._-]+$`；
- `role` 必须是 `policy.roles` 已定义角色；
- `groups` 去重后非空，且每个组都来自 `effective_policy.group_codes()`（配置组 + 管理组 + 代码内置的 `basic`，**允许包含 `admin`**）；未知组在 `error.data.unknown` 列出，`error.data.available` 给出可选值；
- `expires_at` 可空；非 RFC3339 或早于当前时间一律拒绝。

`PATCH /admin/tokens/{id}` 改 `name` / `groups` / `expires_at`，其余字段不变：显式 `null` 表示清空过期时间；只有 `active` 记录可改；换组不换钥匙（token 明文、hash、前缀不变）；写 `token_update`，`changes` 只列真实变化的字段。

写 `admin_change`：`object_type="token"`、`object_id=id`、`action="token_create"`、`source="admin-api"`，`data` 只放上述配置与 `token_prefix`。审计未启用时拒绝写入（`MCP_AUDIT_ERROR`）。

实现细节：新签发/重签发的明文形如 `jumcp_<64 hex>`，明文只在创建/重签发响应里出现一次；库里只存 `sha256`（按 hash 查）；id 形如 `tok_<16 hex>`。

### 7.9 `POST /admin/tokens/{id}/revoke`

```
200: AccessTokenItem          // 直接返回条目（与管理台 `revokeAccessToken` 对齐）
```

- 只置 `enabled=0` + `revoked_at`，不删除行；已撤销再撤销返回 409 `MCP_TOKEN_ALREADY_REVOKED`，且不重复写审计。
- 写 `admin_change`：`action="token_revoke"`（同样不写明文/hash）。
- 不存在返回 404 `MCP_TOKEN_NOT_FOUND`。

### 7.9.1 `DELETE /admin/tokens/{id}`

```
200: { "deleted": true, "id": string }
```

- 只有 `revoked` 或 `expired` 的令牌可硬删除；`active` 返回 409 `MCP_STATE_TRANSITION_INVALID`，`error.data` 含 `token_id`、`status:"active"`、`hint:"先撤销令牌再删除"`。撤销语义不变：撤销仍只置 `revoked_at`，不删行。
- 删除是硬删除记录本身；删除后该组的 `token_count` 与令牌总数自然下降。
- 不存在（含重复删除）返回 404 `MCP_TOKEN_NOT_FOUND`。
- 写 `admin_change`：`object_type="token"`、`object_id=id`、`action="token_delete"`、`outcome="ok"`、`source` 为 admin-api，`data` 见 §2.4；审计保留，**绝不写明文 token 或 hash**。审计未启用时拒绝删除（`MCP_AUDIT_ERROR`）。

### 7.9.2 `POST /admin/tokens/{id}/reissue`

```
200: { "token": "jumcp_<64 hex>", "item": AccessTokenItem }   // 与创建同形，明文只出现一次
```

- 同一记录原地换钥匙：`id`、`name`、`role`、`groups`、`source`、`caller`、`expires_at` 不变，`token` / hash / 前缀更新、`last_used_at` 清空；**旧 token 立即失效**。
- 明文只在本响应出现一次（库里只存 `sha256` 与前缀），管理台据此复制 MCP 接入配置。
- 只有 `active` 可重签；`revoked` / `expired` 返回 409 `MCP_STATE_TRANSITION_INVALID`（`error.data` 含 `token_id`、`status`、`hint`），不改行、不写审计；不存在返回 404 `MCP_TOKEN_NOT_FOUND`。
- 写 `admin_change`：`action="token_reissue"`，`data` 只放配置与新 `token_prefix`，**绝不写明文或 hash**。

### 7.10 `GET /admin/tokens/options`

```
{ roles: [{ code, name, default_groups: string[], default_budget }],
  groups: [{ code, name, source: "builtin"|"policy"|"managed", priority, min_budget, token_count }] }
```

- 角色与组都返回 `code` + `name`：`code` 是权限标识（token.role、token.groups、审计 actor.role 一律用它），`name` 只是中文展示名，**不参与**任何权限判定；
- `roles` 按 code 稳定排序，`name` 非空且 1..64 字符；
- `groups` 首条固定是 `basic`（`source="builtin"`、`name="基础工具"`、`min_budget=800`），其后是配置组 + 管理组；`token_count` 是该组被多少个**未撤销** token 引用；
- 工具粒度不挂在令牌上：某组能看到哪些工具由 `PUT /admin/groups/{code}/exposure` 决定，管理台据此跳转。

### 7.11 角色与组的 code / name 双轨

**角色**：`config/policy.toml` 的 `[roles.<code>]` 是权限标识，`name` 是中文展示名（`数据分析` / `执行器` / `管理员`）。

```
GET /admin/roles
200: { items: [{ code, name, default_groups: string[], default_budget }] }
```

按 code 稳定排序；`name` 必填非空、1..64 字符。token 的 `role`、审计 `actor.role`、组的 `roles` 都存 code。

**组**：配置形状 `{ code, name, priority, min_budget }`。`code` 是 scope / `capability.group` / `token.groups` / `role.default_groups` / 审计的唯一标识；`name` 是中文展示名。只写 `name` 的旧配置把 name 当 code，展示名回退 code；`name` 从不改变可见范围。

```
GET /admin/groups?q=&source=&role=
200: { items: [{ code, name, source: "builtin"|"policy"|"managed", priority, min_budget,
                roles: [code], grantable, capability_count, token_count }], total }
```

- `basic` 是代码内置组，固定出现在列表首位（`source:"builtin"`、`name:"基础工具"`、
  `priority:0`、`min_budget:800`、`roles:[]`、`grantable:false`、`token_count:0`）；
  `capability_count` 是常驻内置工具数（4：`search_capabilities`、`describe_capability`、`list_groups`、`db_run_template`）加当前逐工具加入 `basic` 的上游工具数；
- `q` 对 code/name 做不区分大小写的包含匹配；`source` 只接受 `policy`|`managed`|`builtin`
  （其他值 400 `MCP_VALIDATION_ERROR`）；`role` 是角色 code，精确匹配条目的 `roles`；
- 三层过滤同时生效，`total` 是过滤后的条数；
- 配置组的 `roles` 由 `policy.roles[*].default_groups` 反查（角色 code）；管理组用其 `roles` 列表；
- `grantable` 表示该组能否出现在令牌 `groups` / 角色 `default_groups` 里：只有 `policy` 与
  `managed` 组为 `true`，`basic` 为 `false`（`GET /admin/tokens/options` 的 `groups` 也不含它）。

```
POST /admin/groups            { code, name, priority, min_budget, roles: [code] }
PUT  /admin/groups/{code}     { name, priority, min_budget, roles: [code] }   // body 不接受 code
DELETE /admin/groups/{code}
```

- `code` 建成后不可改：路径即 code，PUT body 里出现 `code` 一律 400；
- `name` 只做展示：trim 后 1..64 字符；code 仍要求 `^[a-z0-9._-]+$`、≤64 字符、保留名 `basic`/`builtin`/`admin` 拒绝（409 `MCP_GROUP_RESERVED`）；
- `config/policy.toml` 的 `[[groups]]` 不得定义 `basic` 或 `builtin`（启动校验失败）；`admin` 仍允许作为配置组存在；
- 配置组只读：POST 重名 / PUT / DELETE 返回 409 `MCP_GROUP_CONFLICT`；
- 组被能力或 token 引用时删除返回 409 `MCP_GROUP_IN_USE`，`error.data` 同时给 `capability_count` 与 `token_count`；
- 管理组表用 `groups.name` 列存 code，展示名存 `groups.display_name`（该列为空串时 API 回退 code），编辑只改展示列。

审计：`object_type=group`、`object_id=code`；`changes` 记录 `name` / `priority` / `min_budget` / `roles` 的真实变化（`name` 是展示名），`data.group` 带 `{ code, name, priority, min_budget, roles }`。

### 7.12 运行期系统设置

```
GET /admin/settings
PUT /admin/settings
```

响应固定包含三段：

```
{ defaults:  { resident_limit, flatten_threshold, budget_overflow, tenant_budget_cap,
               roles: [{ code, name, default_budget }] },
  overrides: { resident_limit: number|null, flatten_threshold: number|null,
               budget_overflow: "fail"|"truncate"|null, tenant_budget_cap: number|null,
               role_budgets: { [code]: number } },
  effective: { 同 defaults 形状 } }
```

- `defaults` 来自环境变量（`JUMCP_MCP_RESIDENT_LIMIT`）与 `config/policy.toml`；`overrides` 存在 registry SQLite 的 `registry_meta.runtime_settings`（JSON），跨实例共用同一 SQLite 即同步；
- `PUT` body 是完整的 `overrides` 形状（缺省字段/null 表示回落默认，`role_budgets` 缺省或空对象清空）；校验复用启动约束：`resident_limit` 与角色/租户预算 ≥ 800（`MIN_VIABLE_BUDGET`）、`flatten_threshold` ≥ 0、`budget_overflow ∈ {fail, truncate}`、角色必须存在于 `policy.roles`；非法返回 400 `MCP_VALIDATION_ERROR`；
- 读路径不缓存，每次请求现查 SQLite：保存后下一次 MCP 请求即生效；
- 覆盖值优先于 env / `policy.toml`；`resident_limit` 决定 `tools/list` 常驻预算上限，`flatten_threshold` 决定目录平铺阈值，`budget_overflow` 决定 schema 超限时的拒绝/截断，`tenant_budget_cap` 与 `role_budgets` 合并进 `effective_policy`；
- 写 `admin_change`：`object_type="settings"`、`object_id="runtime"`、`action="settings_update"`，`changes` 记录字段前后值。

## 8. 发布与可见性是两步

1. `POST /admin/capabilities/{id}/publish`：`review → published`，必须带外部审批单号 `approval_id`；批准人取当前 token 派生身份并记入 `approval.approved_by`（`source="external"`、`verified=false`）。MCP 侧对应 `admin_publish_capability`：admin agent 自审发布，`source="agent"`、`verified=true`，可同一次调用顺带设置可见性；它同样要求能力处于提审态（`draft` 会先由服务端提审，`deprecated` 直接拒绝），且不能改定义。
2. `POST /admin/capabilities/{id}/visibility`：设置 `discoverable` / `callable`。

**发布 ≠ 对调用方开放**：只有两个开关都打开、且调用方属于该能力所在组，才既出现在 `tools/list`/`search` 又能 `tools/call`。管理台「审批」分栏把两步合并为一次操作，但仍是两次独立请求；第二步失败不会回滚已发布状态，界面会明确提示「已发布但可见性保存失败」。

agent 侧推荐在 `admin_publish_capability` 里一并传 `discoverable` / `callable`，否则发布后仍是 `callable=false`，紧接着的 `db_run_template` 返回 `MCP_CAPABILITY_NOT_FOUND`（消息「能力不存在或不可见」）——看起来像登记失败，实际只是没开调用面。

可见性判定只看组名与调用方角色；组的 `min_budget` / `priority` 不改变可见范围。

## 9. 旧行边界（旧格式事件）

审计表是 append-only（`BEFORE UPDATE` / `BEFORE DELETE` trigger 直接 `RAISE(ABORT)`），因此：

- **不回填**：旧行不会被改写成新格式，也不会补 `object_type` / `object_id` / `action`；
- **不做字段回退**：读取端不尝试从 `capability_id` / `diff` / `approval_id` / `before_hash` / `after_hash` 还原语义；
- **只显示原始载荷**：管理台对旧格式事件标注「旧格式事件，仅原始载荷」，只折叠展示 payload 原文；
- **不计入统计**：工具台账与调用明细只聚合带 `object_id` 的新格式事件，旧调用的次数、成功率、token、缓存等全部不参与；`object_id` / `object_type` 过滤同样匹配不到旧行；
- 两类记录在同一个 `total` 里计数（审计查询不区分新旧）。

## 10. 数据库与 append-only

- SQLite 单表 `audit_events`，主键 `event_id`；索引 `(tenant, ts)`、`(event_type, ts)`。
- `capability_versions` 主键 `(capability_id, version)`；`BEFORE UPDATE OF definition_json, definition_hash, capability_id, version` 禁止定义改写，但允许审批元数据（`status`/`submitted_*`/`approved_*`/`approval_id`）在版本行上盖章；`BEFORE DELETE` 全表禁止。
- 哈希链校验结果通过 `/health` 的 `audit_chain`（`valid`/`tampered`/`error`）暴露；该判定有 60 秒缓存（`/health` 免鉴权，不能每次探针都全表重算哈希链），需要即时结论时调管理面 `GET /admin/audit/verify`（返回 `audit_chain` 与 `audit_chain_detail`，并刷新缓存）。静态审计快照就绪后 `/health` 另带 `static_audit:{generated_at,candidates}`，刷新停摆时这里会停在旧时间。
- 未认证请求的拒绝（`/mcp` 缺/无效 token、`/admin/*` 无/无效会话、登录口跨站 403/畸形 body 400/失败 401/限流 429、注销跨站 403）**不写 `policy_decision`**：这些入口免鉴权，逐条落审计等于给匿名请求一个线性放大审计库写入的通道。已认证请求的拒绝仍照常写审计。
- registry 库新增 `access_tokens`（`CREATE TABLE IF NOT EXISTS` + `ensure_column` 补列，旧库不受影响）：
  `id, name, token_hash(UNIQUE), token_prefix, tenant, role, groups_json, source, caller, enabled, created_at, created_by, expires_at, revoked_at, last_used_at`。
- 迁移一次到位（`CapabilityStore::open`，幂等）：`DROP COLUMN access_tokens.builtin_tools_json`、`DROP COLUMN mcp_upstreams.group_code`（含 `idx_upstream_group`）；旧 `mcp_upstream_tool_groups` 行转成 `mcp_group_tool_rules(state='include')` 后整表 DROP。
- 组内两层暴露两张表：`mcp_group_upstreams(group_code, upstream_id, updated_at)`（第一层整台授予）与 `mcp_group_tool_rules(group_code, upstream_id, tool_name, state IN ('include','exclude'), updated_at)`（第二层逐工具，每组每台上限 128 条）。

## 11. MCP 接入令牌与 scope

### 11.1 鉴权边界

- `/mcp` 接受 `Authorization: Bearer <平台生成的 access token>`；没有该头时回落到 `?access_token=<token>`（仅此一个参数名，仅 MCP 面；两者同时给以头为准）。token 必须命中 `access_tokens` 且状态为 `active`（未撤销、未过期）。缺 token / 未知 / 撤销 / 过期一律 `MCP_UNAUTHORIZED`（HTTP 200 + JSON-RPC 错误，与既有入口一致），不存在静态 token 兜底。
- 成功鉴权后刷新 `last_used_at`；刷新失败只记日志，不让已认证请求失败。
- 管理面 `/admin/*` 只认管理员会话 cookie（账号口令登录），数据库 access token 不能访问管理面。
- HTTP 启动不要求 `JUMCP_AGENT_TOKENS`；空库里还没有管理员时要求 `JUMCP_ADMIN_USERNAME` / `JUMCP_ADMIN_PASSWORD`。

### 11.2 Actor 与来源

- `Actor.actor_id = token.caller`、`role = token.role`、`token_id = token.id`、`source = token.source`；
  审计 `ActorRef` 相应带出可选 `token_id` / `source`。
- 管理面事件 `source="admin-api"`；stdio 不写 `source`/`token_id`。
- `X-MCP-Tool-Groups` 与 `initialize._meta.mcp.groups` 只改变组集合，不改变 `token_id`/`source`。

### 11.3 scope 规则

- token 的 `groups` 同时是**默认组与硬上限**：未声明时使用它；header/`_meta` 只能在其中收窄。越界仍按租户模式判定（strict → `MCP_GROUP_FORBIDDEN`，intersect → 裁剪并标记 degraded），**永远不会扩展到角色默认组**。
- 工具粒度不挂在令牌上。工具对一次 scope 可见 ⇔ **任一** scope 组可见；某组内可见 = 整台授予且没有该组的 `exclude` 规则，或该组有显式 `include` 规则（无规则行 = 继承第一层）。
- 常驻元工具（`search_capabilities` / `describe_capability` / `list_groups` / `db_run_template`）属于组 `basic`，`admin_*` 属于组 `admin`：没有这两个组就看不到、也调不通，不存在隐式公共通道。
- `admin` 类别上游与 `admin_` 前缀工具只能进 `admin` 组：写入时 409 `MCP_UPSTREAM_TOOL_NOT_ELIGIBLE`，读取时（`projection` / `resolve` / 预检）再叠一次同样的判定。
- 未授予或被规则排除的 `tools/call` 回包与"名字不存在"同构（`-32602`），审计照写 `policy_decision`（surface `mcp/upstream-groups`），调用台账照写 `tool_call`。
- managed 能力仍按组过滤（`published ∧ discoverable/callable ∧ group ∈ scope`）；header/`_meta` 同样不能扩大 token 组。
- stdio/管理面 actor 的 `allowed_groups` 为 `None`，但内置工具仍按组放行：默认 scope 需要包含 `basic` / `admin`。

### 11.4 引导导入（兼容旧 dev/e2e）

启动时若 `access_tokens` 为空且 `JUMCP_AGENT_TOKENS` 非空，把每个静态 token 一次性导入为 active 记录：
`name="环境引导令牌"`、`source="bootstrap"`、`caller=agent_id`、`role` 同配置、`groups=该角色 default_groups`、`created_by="env"`；日志输出「已导入 N 个引导令牌」。
可见性完全由这些组决定：角色默认组没有 `basic` 就看不到常驻元工具，需要的话在配置里显式加上。
导入的是同一明文的 sha256，原静态 token 仍可用；表非空时绝不重导。
