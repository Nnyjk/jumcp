/**
 * 领域类型：与后端 admin API 的真实响应结构一一对应。
 * 审计事件按结构化载荷建模：payload 只认结构化字段，缺失时不做字段回退。
 */

/** event_type 闭集。 */
export type AuditEventType =
  | 'tools_list_served'
  | 'capability_search'
  | 'capability_describe'
  | 'tool_call'
  | 'template_run'
  | 'policy_decision'
  | 'admin_change'

/** actor{type,id,role}；MCP token 事件额外带来源与 token_id，非 token 事件没有这两个字段。 */
export interface AuditActor {
  type: string
  id: string
  role: string
  source?: string | undefined
  token_id?: string | undefined
}

/** 审计对象类型：治理对象与运行期对象共用一套枚举。 */
export type AuditObjectType =
  | 'capability'
  | 'group'
  | 'tool'
  | 'template'
  | 'catalog'
  | 'request'
  | 'token'
  | 'upstream'
  | 'admin_user'
  | 'session'
  | 'settings'

/** 审计动作：治理动作与运行期动作分开取值，但共用同一字段。 */
export type AuditAction =
  | 'create'
  | 'update_definition'
  | 'submit'
  | 'publish'
  | 'reject'
  | 'visibility'
  | 'deprecate'
  | 'group_create'
  | 'group_update'
  | 'group_delete'
  | 'group_upstreams'
  | 'group_tool_rules'
  | 'token_create'
  | 'token_update'
  | 'token_revoke'
  | 'token_reissue'
  | 'token_delete'
  | 'settings_update'
  | 'invoke'
  | 'search'
  | 'describe'
  | 'list_tools'
  | 'deny'
  | 'refresh'
  | 'call'
  | 'admin.create'
  | 'admin.update'
  | 'admin.delete'
  | 'admin.login'
  | 'admin.logout'

export type AuditOutcome = 'ok' | 'error' | 'denied' | 'summary'

/** 单字段变更：before/after 是原始值，可能是任意 JSON。 */
export interface AuditChange {
  field: string
  before: unknown
  after: unknown
}

/**
 * 审批信息。`source=external` 是外部审批系统单号（系统只存不校验真伪，`verified` 恒 false）；
 * `source=agent` 是 MCP 面令牌自审（`verified` 恒 true）。没有审批单时整个字段为 null。
 */
export interface AuditApproval {
  id: string
  source: 'external' | 'agent'
  verified: boolean
  submitted_by: string | null
  approved_by: string | null
  approved_at: string | null
}

/**
 * 结构化审计载荷。非结构化事件整块缺失这些字段：`structuredPayload()` 判定为无结构化载荷，
 * 页面只展示原始载荷，不尝试从 capability_id/diff/approval_id 还原语义。
 */
export interface AuditPayload {
  object_type?: AuditObjectType | undefined
  object_id?: string | undefined
  action?: AuditAction | undefined
  outcome?: AuditOutcome | undefined
  error_code?: string | null | undefined
  error_message?: string | null | undefined
  from_status?: string | null | undefined
  to_status?: string | null | undefined
  changes?: AuditChange[] | undefined
  approval?: AuditApproval | null | undefined
  reason?: string | null | undefined
  /** 载荷结构版本（固定为 1）；能力/模板版本一律读 data.version。 */
  schema_version?: number | null | undefined
  correlation_id?: string | null | undefined
  data?: Record<string, unknown> | undefined
}

/**
 * 审计 envelope。hash/prev_hash 仅保留原始值，不作为一等展示字段。
 * `surface` 是来源面：`admin`（管理台）或 `mcp`（MCP 面），旧库历史行可能是空串。
 */
export interface AuditEnvelope {
  event_id: string
  ts: string
  tenant: string
  surface?: string | undefined
  actor: AuditActor
  event_type: AuditEventType
  payload: AuditPayload & Record<string, unknown>
  prev_hash?: string | undefined
  hash?: string | undefined
}

/** 分页响应（能力清单）：limit 默认 50、上限 200，超限被夹紧而不是报错。 */
export interface Page<T> {
  items: T[]
  total: number
  limit: number
  offset: number
}

/** 不分页的清单响应：审核队列、组、令牌、账户、上游与角色都只返回 {items,total}。 */
export interface ItemPage<T> {
  items: T[]
  total: number
}

export type AuditOrder = 'asc' | 'desc'

/** 审计事件响应：事件数组键名是 events，不是 items。 */
export interface AuditPage {
  events: AuditEnvelope[]
  total: number
  limit: number
  offset: number
  order?: AuditOrder
}

/** admin_audit_queries 支持的过滤条件（后端 FILTER_KEYS 白名单，不含 session_id）。 */
export interface AuditQuery {
  tenant?: string | undefined
  event_type?: string | undefined
  object_type?: string | undefined
  object_id?: string | undefined
  actor_id?: string | undefined
  event_id?: string | undefined
  actor_role?: string | undefined
  token_id?: string | undefined
  ts_after?: string | undefined
  ts_before?: string | undefined
  order?: AuditOrder | undefined
  /** 来源面：不传即后端缺省返回全部（等价 all）。 */
  surface?: 'admin' | 'mcp' | undefined
}

/** GET /admin/session：会话（HttpOnly cookie）与 GET /admin/me 共用的当前主体形态。 */
export interface AdminActor {
  /** 审计身份：账号 username（可被改名，改名后此处随之变化）。 */
  id: string
  /**
   * 账号主键（32 位十六进制串），由会话响应带回。
   * 判断「删除/停用的是不是自己」只能靠它；旧后端不返回该字段时缺失。
   */
  user_id?: string | undefined
  role: string
  type: string
}

/** GET /admin/me 的主体：与会话主体同一形态。 */
export type AdminIdentity = AdminActor

/** GET /admin/session 的响应体。 */
export interface AdminSession {
  actor: AdminActor
}

/** 生命周期状态（与双布尔正交）。 */
export type CapabilityStatus = 'draft' | 'review' | 'published' | 'deprecated'

export type CapabilityKind = 'tool' | 'template' | 'endpoint'

export type CapabilityRisk = 'read' | 'write' | 'sensitive' | 'admin'

/** 来源：builtin 由进程内注册，managed 由管理台维护。 */
export type CapabilitySource = 'builtin' | 'managed'

/** 能力记录（后端以 id 为能力标识，不是 capability_id）。 */
export interface CapabilityItem {
  id: string
  kind: CapabilityKind
  group: string
  risk: CapabilityRisk
  status: CapabilityStatus
  discoverable: boolean
  callable: boolean
  version: number
  definition_hash: string
  successor_id: string
  /** 最后变更（含可见性）；定义本身的更新时间见 definition_updated_at。 */
  last_changed_at: string | null
  submitted_by: string | null
  submitted_at: string | null
  /** 仅详情接口返回（最近一次版本时间）；列表行没有该字段。 */
  definition_updated_at: string | null
  /** 后端不返回：内置能力没有注册表行（详情 404），来源由页面据此判定。 */
  source?: CapabilitySource | undefined
}

/** 审核队列条目：draft / review 的摘要视图。 */
export interface ReviewQueueItem {
  id: string
  kind: CapabilityKind
  group: string
  risk: CapabilityRisk
  status: CapabilityStatus
  version: number
  submitted_by: string | null
  submitted_at: string | null
  last_changed_at: string | null
  definition_hash: string
}

/** POST /admin/capabilities/{id}/reject 的 200 响应：退回后回到 draft。 */
export interface RejectedCapability {
  id: string
  status: 'draft'
  version: number
  last_changed_at: string | null
  reason: string
}

/** 能力列表查询参数（后端 capabilities 接口白名单）。 */
export interface CapabilityQuery {
  status?: string
  group?: string
  q?: string
}

/** 健康检查：链校验结论。 */
export type AuditChainState = 'valid' | 'tampered' | 'error'

export interface HealthPayload {
  status: string
  version: string
  audit_chain: AuditChainState
  /** 篡改事件 id 或校验失败原因：可能是字符串或对象，按原样转文本展示。 */
  audit_chain_detail?: unknown
}

/** 工具台账：统计视图的 kind 可能来自未纳管定义，故保留 unknown。 */
export type ToolKind = 'template' | 'tool' | 'endpoint' | 'unknown'

/** 生命周期在能力状态之外还可能出现 builtin（内置）与 unknown。 */
export type ToolLifecycle = CapabilityStatus | 'builtin' | 'unknown'

export type ToolSource = 'builtin' | 'managed'

export type ToolHealth = 'ok' | 'degraded' | 'failing' | 'unknown'

export type ToolCallOutcome = 'ok' | 'summary' | 'error' | 'denied' | 'unknown' | 'budget_rejected'

export interface ToolStatsWindow {
  days: number
  from: string
  to: string
}

/** GET /admin/tools/stats 的单行工具统计。比率是 0–1 小数，token 是该时间窗内的聚合值。 */
export interface ToolStatsRow {
  id: string
  kind: ToolKind
  /**
   * 上游分类（basic / analysis / admin / custom）。旧统计行没有该字段：
   * 台账显示破折号，不按 kind 或来源推断。
   */
  category?: string
  group: string
  lifecycle_status: ToolLifecycle
  risk: CapabilityRisk | null
  discoverable: boolean | null
  callable: boolean | null
  version: number | null
  last_changed_at: string | null
  source: ToolSource
  health: ToolHealth
  calls: number
  success: number
  failure: number
  success_rate: number | null
  cache_hits: number
  /** 缓存命中率（0–1）：只有模板类行且窗口内有调用才有值，其余为 null（不是 0）。 */
  hit_rate: number | null
  retries: number
  avg_response_tokens: number | null
  p95_response_tokens: number | null
  max_response_tokens: number | null
  last_call_at: string | null
  last_outcome: ToolCallOutcome | null
  /** 窗口内最后 20 次调用的 token 数，按时间升序。 */
  recent_tokens: number[]
}

export interface ToolStatsPayload {
  window: ToolStatsWindow
  /** true 表示窗口内事件超过后端扫描上限（50000 条），统计只是下界。 */
  truncated: boolean
  tools: ToolStatsRow[]
}

/** 候选聚合族：决定建议模板的标识与证据含义。 */
export type CandidateFamily = 'sql' | 'file' | 'http' | 'tool'

/** 固化推荐档位。 */
export type CandidateTier = 'high' | 'medium' | 'low'

/** 已固化覆盖态。 */
export type CandidateCoverageStatus =
  | 'uncovered'
  | 'draft_exists'
  | 'covered_bypassed'
  | 'covered_active'

/** 多维度评分拆解。 */
export interface CandidateScoreBreakdown {
  recurrence: number
  refinement: number
  templateability: number
  cost: number
  breadth: number
  reliability_penalty: number
  coverage_adjustment: number
}

/** 已固化模板覆盖信息。 */
export interface CandidateCoverage {
  status: CandidateCoverageStatus
  templates: string[]
  template_calls: number
}

/** GET /admin/tools/candidates 的单条候选。 */
export interface ToolCandidate {
  /** 聚合对象：SQL 表名 / 文件路径 / host+path / 上游工具。 */
  subject: string
  family: CandidateFamily
  upstream_id: string
  upstream_tool: string
  score: number
  tier: CandidateTier
  /** 当前固化通道是否可直接起草模板（SQL 为 true）。 */
  actionable: boolean
  calls: number
  ok_calls: number
  active_days: number
  longest_segment: number
  refined_calls: number
  failures: number
  converged_retries: number
  distinct_tokens: number
  dominant_shape_ratio: number | null
  dominant_shape: string | null
  distinct_variants: number
  avg_elapsed_ms: number | null
  avg_response_tokens: number | null
  breakdown: CandidateScoreBreakdown
  signals: string[]
  coverage: CandidateCoverage
  /** 后端给出的加减分理由，原样展示，不在前端重算。 */
  reasons: string[]
  last_call_at: string | null
  last_outcome: string | null
  /** 最近一次调用的入参原文；缺证据时为 null。 */
  last_arguments: unknown
  /** 主结构下最近一次成功调用的推荐固化入参；缺证据时为 null。 */
  sample_arguments: unknown
}

export interface ToolCandidatesPayload {
  /** live=本次现扫审计；scheduled=后台快照。 */
  source: 'live' | 'scheduled'
  generated_at: string
  scanned_calls: number
  window: ToolStatsWindow
  /** 评分权重随结果回显，用于解释分项。 */
  weights: Record<string, number>
  truncated: boolean
  candidates: ToolCandidate[]
}

/** GET /admin/tools/{id}/calls 的单条调用记录。 */
export interface ToolCallRecord {
  event_id: string
  ts: string
  event_type: AuditEventType
  object_type: AuditObjectType
  object_id: string
  actor: {
    id: string | null
    role: string | null
    source?: string | null
    token_id?: string | null
  }
  outcome: string
  tokens: number | null
  cache: string | null
  /** 缓存命中或拒绝路径没有执行 SQL，后端以 null/0 表示「未执行」。 */
  elapsed_ms: number | null
  version: number | null
  error_code: string | null
  error_message: string | null
  /** 原始入参对象，可能为 null。 */
  arguments: unknown
  /** 实际执行的 SQL/脚本，无则为 null。 */
  executed_script: string | null
  /** SQL 占位符 ? 的绑定值，按顺序排列。 */
  bound_params: unknown[] | null
}

export interface ToolCallsPage {
  id: string
  total: number
  limit: number
  offset: number
  calls: ToolCallRecord[]
}

/** 新建草案的 201 响应：status 恒为 draft（尚未提交审核）。 */
export interface CreatedCapability {
  id: string
  status: string
  version: number
  definition_hash: string
  last_changed_at?: string | null
}

/** GET /admin/capabilities/{id}：能力完整记录 + 定义正文。 */
export interface CapabilityDetail extends CapabilityItem {
  definition: Record<string, unknown>
}

/** GET /admin/capabilities/{id}/versions 的单条版本记录。 */
export interface CapabilityVersion {
  version: number
  definition: Record<string, unknown>
  definition_hash: string
  status: string | null
  created_at: string | null
  submitted_by: string | null
  submitted_at: string | null
  approved_by: string | null
  approved_at: string | null
  approval_id: string | null
}

export interface CapabilityVersionsPage {
  items: CapabilityVersion[]
  total: number
}

/** PUT /admin/capabilities/{id}/definition 的 200 响应。 */
export interface UpdatedCapabilityDefinition {
  id: string
  status: CapabilityStatus
  version: number
  definition_hash: string
  last_changed_at: string | null
}

/**
 * 组的来源：policy 来自 config/policy.toml（只读），managed 由管理台维护，
 * builtin 是后端合成的只读组（代表一份固定的内置能力集合）。
 */
export type GroupSource = 'policy' | 'managed' | 'builtin'

/** 组：`code` 是契约值（能力、令牌、审计都用它），`name` 只用于展示。 */
export interface GroupItem {
  code: string
  name: string
  source: GroupSource
  priority: number
  min_budget: number
  roles: string[]
  /** 是否可作为上游/工具的授权组；所有组都可授予（含 basic）。 */
  grantable: boolean
  capability_count: number
  token_count: number
}

export interface GroupPage {
  items: GroupItem[]
  total: number
}

/** GET /admin/groups 的过滤条件：q 同时匹配 code/name，source/role 精确匹配；后端不分页。 */
export interface GroupQuery {
  q?: string | undefined
  source?: GroupSource | undefined
  role?: string | undefined
  /** 后端忽略该参数（组清单一次返回全部）：留着只为兼容既有调用方，不参与过滤。 */
  limit?: number | undefined
}

/** 新建组的 body（POST /admin/groups）。 */
export interface GroupCreateInput {
  code: string
  name: string
  priority: number
  min_budget: number
  roles: string[]
}

/** 更新组的 body（PUT /admin/groups/{code}）：code 不可改。 */
export interface GroupUpdateInput {
  name: string
  priority: number
  min_budget: number
  roles: string[]
}

/** 角色：`code` 是契约值（令牌、组、审计都用它），`name` 只用于展示。 */
export interface RoleItem {
  code: string
  name: string
  default_groups: string[]
  default_budget: number
}

/** GET /admin/roles：角色清单不分页。 */
export interface RolePage {
  items: RoleItem[]
}

export type BudgetOverflowPolicy = 'fail' | 'truncate'

/** 系统设置里的角色预算条目（默认值或生效值）。 */
export interface SettingsRoleBudget {
  code: string
  name: string
  default_budget: number
}

/** 系统设置默认值：来自环境变量与 config/policy.toml。 */
export interface SettingsDefaults {
  resident_limit: number
  flatten_threshold: number
  budget_overflow: BudgetOverflowPolicy
  tenant_budget_cap: number
  roles: SettingsRoleBudget[]
}

/** 系统设置覆盖值：null / 空对象表示回落默认。 */
export interface SettingsOverrides {
  resident_limit: number | null
  flatten_threshold: number | null
  budget_overflow: BudgetOverflowPolicy | null
  tenant_budget_cap: number | null
  role_budgets: Record<string, number>
}

/** 系统设置实际生效值。 */
export interface SettingsEffective {
  resident_limit: number
  flatten_threshold: number
  budget_overflow: BudgetOverflowPolicy
  tenant_budget_cap: number
  roles: SettingsRoleBudget[]
}

/** GET /admin/settings 与 PUT /admin/settings 的响应。 */
export interface RuntimeSettingsView {
  defaults: SettingsDefaults
  overrides: SettingsOverrides
  effective: SettingsEffective
}

/** 管理账户状态：disabled 不能再登录，但历史审计记录保留。 */
export type AdminAccountState = 'active' | 'disabled'

/**
 * GET /admin/admins 的单条账户。
 * `id` 是账号主键（创建时生成的随机 32 位串），不是用户名；`username` 才是登录名。
 * 两者独立：username 可以改，改完 `id` 不变，因此所有写操作路径都用 `id`。
 * `last_login_at` 从未登录时为 null。
 */
export interface AdminAccount {
  /** 账号主键：所有写操作（PATCH/DELETE）的路径参数，改名不影响。 */
  id: string
  /** 登录名：3–32 位，可被改名；展示与排序用它。 */
  username: string
  state: AdminAccountState
  created_at: string
  updated_at: string
  last_login_at: string | null
}

/** GET /admin/admins：账户清单不分页。 */
export interface AdminAccountPage {
  items: AdminAccount[]
  total: number
}

/** POST /admin/admins 的 body：用户名 3–32 位 [a-z0-9._-]，密码 ≥12 位（后端校验）。 */
export interface AdminAccountCreateInput {
  username: string
  password: string
}

/** PATCH /admin/admins/{id} 的 body：任意子集，未出现的字段不改。 */
export interface AdminAccountUpdateInput {
  username?: string
  password?: string
  state?: AdminAccountState
}

/** MCP 接入令牌状态：expired 由后端按 expires_at 派生，revoked 为手工撤销。 */
export type AccessTokenStatus = 'active' | 'revoked' | 'expired'

/** GET /admin/tokens 的单条令牌记录；明文 token 只出现在创建响应里。 */
export interface AccessTokenItem {
  id: string
  name: string
  token_prefix: string
  tenant: string
  role: string
  groups: string[]
  source: string
  caller: string
  status: AccessTokenStatus
  created_at: string
  created_by: string
  expires_at: string | null
  last_used_at: string | null
  revoked_at: string | null
}

export interface AccessTokenPage {
  items: AccessTokenItem[]
  total: number
}

/** POST /admin/tokens 的 body；expires_at 为 RFC3339，留空表示永不过期。 */
export interface AccessTokenCreateInput {
  name: string
  role: string
  groups: string[]
  source: string
  caller: string
  expires_at?: string | null
}

/**
 * PATCH /admin/tokens/{id} 的 body：只改这三个字段，未出现的键不动。
 * `expires_at: null` 表示清空过期时间（永不过期）。
 */
export interface AccessTokenUpdateInput {
  name?: string
  groups?: string[]
  expires_at?: string | null
}

/**
 * POST /admin/tokens 的 201 响应：token 只在这一次返回。
 * POST /admin/tokens/{id}/reissue 也复用该形状（200），token 同样只出现一次。
 */
export interface AccessTokenCreated {
  token: string
  item: AccessTokenItem
}

/** DELETE /admin/tokens/{id} 的 200 响应：记录被硬删除，审计事件另行保留。 */
export interface DeletedAccessToken {
  deleted: boolean
  id: string
}

/** options.roles 与 GET /admin/roles 同形：展示名由 name 提供，令牌里存 code。 */
export type TokenRoleOption = RoleItem

export interface TokenGroupOption {
  code: string
  name: string
  source: GroupSource
  priority: number
  min_budget: number
  token_count: number
}

/** GET /admin/tokens/options：角色与可授权组；工具粒度归组内暴露矩阵管。 */
export interface TokenOptions {
  roles: TokenRoleOption[]
  /** 组的权威来源是 GET /admin/groups；这里保留后端字段但不作为展示来源。 */
  groups: TokenGroupOption[]
}

/* ----------------------------- MCP 上游接入 ------------------------------ */

/** 上游传输方式：http 走 URL，stdio 走 command + args。 */
export type UpstreamTransport = 'http' | 'stdio'

/** 上游分类：三组内置工具（basic/analysis/admin）与自定义接入。 */
export type UpstreamCategory = 'basic' | 'analysis' | 'admin' | 'custom'

/** 上游探测状态：unknown 表示尚未探测或后端无法判定。 */
export type UpstreamStatus = 'ok' | 'degraded' | 'error' | 'unknown'

/** GET /admin/upstreams 的单条上游记录。 */
export interface UpstreamItem {
  id: string
  name: string
  transport: UpstreamTransport
  url: string | null
  command: string | null
  args: string[]
  env: Record<string, string>
  headers: Record<string, string>
  category: UpstreamCategory
  enabled: boolean
  timeout_ms: number
  status: UpstreamStatus
  /** 探测结论的人话说明；正常时可能为空串。 */
  status_message: string
  tool_count: number
  last_checked_at: string | null
  updated_at: string
  /** 通过安装目录创建时带目录项 id 与安装版本；手工接入两者均为 null。 */
  catalog_id?: string | null
  catalog_version?: string | null
}

/**
 * POST/PUT /admin/upstreams 的 body。
 * `id` 只在创建时有意义：PUT 的 id 不可改，与路径不一致会被 400（MCP_UPSTREAM_INVALID）拒绝。
 * env/headers 的值支持 `env:NAME` 引用，GET 会把 Authorization/Cookie 等敏感值显示为 `***`，
 * 原样回传即保持原值。
 */
export interface UpstreamInput {
  id: string
  name: string
  transport: UpstreamTransport
  url?: string | null
  command?: string | null
  args: string[]
  env: Record<string, string>
  headers: Record<string, string>
  category: UpstreamCategory
  enabled: boolean
  timeout_ms: number
}

/** GET /admin/upstreams/{id}/tools 的单条工具；GET 只读缓存，不触网。 */
export interface UpstreamToolItem {
  /** 上游原始工具名。 */
  name: string
  /** 暴露给调用方的工具名。 */
  exposed_name: string
  /** 维护通道工具（admin 类别上游或 `admin_` 前缀）只能进 admin 组。 */
  admin_only: boolean
  description: string
}

/** GET /admin/upstreams/{id}/tools 的响应；无缓存时 status=unknown 且 tools 为空。 */
export interface UpstreamToolsPayload {
  status: UpstreamStatus
  status_message: string
  last_checked_at: string | null
  /** 已授予该上游的组。 */
  groups: string[]
  tools: UpstreamToolItem[]
  total: number
}

/** 逐工具规则：include 强制纳入、exclude 强制排除、null 回到继承第一层。 */
export type GroupToolRuleState = 'include' | 'exclude'

/** GET /admin/groups/{code}/exposure 的上游行：第一层授予。 */
export interface GroupExposureUpstream {
  id: string
  name: string
  category: UpstreamCategory
  /** 维护通道上游只能进 admin 组。 */
  admin_only: boolean
  /** 停用的上游仍会列出（授予与规则保留，投影阶段被跳过）。 */
  enabled: boolean
  granted: boolean
  tool_count: number
}

/**
 * GET /admin/groups/{code}/exposure 的逐工具行。
 * state=inherit 时是否可见由第一层授予决定；孤儿行（orphaned=true）指规则还在、工具已不在缓存里。
 */
export interface GroupExposureTool {
  upstream_id: string
  tool: string
  exposed: string
  state: GroupToolRuleState | 'inherit'
  visible: boolean
  admin_only: boolean
  orphaned: boolean
}

/** GET /admin/groups/{code}/exposure 的响应：两层暴露的合并视图。 */
export interface GroupExposurePayload {
  group: string
  upstreams: GroupExposureUpstream[]
  tools: GroupExposureTool[]
}

/**
 * PUT /admin/groups/{code}/exposure 的 body，合并语义：
 * `upstreams` 只写出现过的上游；`tools` 的 `null` 表示删除规则、回到继承。
 * 校验是整请求粒度：任一条不合法（上游不存在、工具未知、维护通道进了非 admin 组）整体 409。
 */
export interface GroupExposureInput {
  upstreams?: Record<string, boolean>
  tools?: Record<string, Record<string, GroupToolRuleState | null>>
}

/** PUT 的响应：最新视图 + 实际变更项。 */
export interface UpdatedGroupExposure {
  exposure: GroupExposurePayload
  changes: {
    upstreams: number
    tools: number
  }
}

/* ----------------------------- MCP 安装目录 ------------------------------ */

/** 目录表单字段的控件类型；password 只用于输入，任何响应都不回显。 */
export type McpCatalogFieldKind = 'text' | 'password'

/**
 * GET /admin/mcp/catalog 包定义里的一个安装字段。
 * default 是目录给出的默认值（null 表示无默认）；secret 表示后端按敏感值存储。
 */
export interface McpCatalogField {
  key: string
  label: string
  kind: McpCatalogFieldKind
  required: boolean
  secret: boolean
  default: string | null
  placeholder?: string | null
  help?: string | null
}

/** 目录声明的工具名与用途说明（只用于展示，工具本身由后端注册）。 */
export interface McpCatalogTool {
  name: string
  summary: string
}

/**
 * 已安装实例：`upstream_id` 即 /admin/upstreams/{id} 的 id。
 * `config` 只含非密字段的当前值；密字段只暴露是否已写入（`secrets_set`），值本身任何响应都不回显。
 */
export interface McpCatalogInstallation {
  upstream_id: string
  name: string
  enabled: boolean
  transport: 'http'
  url: string
  config: Record<string, string>
  secrets_set: Record<string, boolean>
  /** 安装时的包版本；与包当前 version 不一致即需要重装/核对。 */
  catalog_version: string
  created_at: string
  updated_at: string
}

/** GET /admin/mcp/catalog 的单个安装包；内置包一律以 http 传输接入。 */
export interface McpCatalogEntry {
  id: string
  name: string
  summary: string
  version: string
  tags: string[]
  transport: 'http'
  default_upstream_id: string
  fields: McpCatalogField[]
  tools: McpCatalogTool[]
  installations: McpCatalogInstallation[]
}

/** GET /admin/mcp/catalog：目录不分页。 */
export interface McpCatalogPage {
  items: McpCatalogEntry[]
}

/**
 * POST /admin/mcp/catalog/{id}/install 的 body。
 * upstream_id/name 省略时由后端按默认值生成；config 只携带安装字段的键值。
 */
export interface McpInstallInput {
  upstream_id?: string
  name?: string
  enabled?: boolean
  config: Record<string, string>
}

/** POST install 的 200 响应：upstream 与 GET /admin/upstreams/{id} 同形。 */
export interface McpInstallResult {
  upstream: UpstreamItem
}

/**
 * PATCH /admin/mcp/catalog/{id}/install/{upstream_id}/config 的 body。
 * 非密字段全量提交（空串表示清空）；密字段只提交本次输入，缺键表示保持原值。
 */
export interface McpInstallConfigInput {
  config: Record<string, string>
}

/** DELETE /admin/mcp/catalog/{id}/install/{upstream_id} 的 200 响应。 */
export interface DeletedMcpInstallation {
  deleted: boolean
}

/* ---------------------------- 传输加密密钥 ------------------------------ */

/**
 * GET /admin/transport-key：浏览器做密码字段传输加密用的密钥。
 * `key` 是 32 字节的 64 位小写 hex；只在内存中使用，不落任何 Web Storage。
 */
export interface TransportKey {
  algorithm: 'AES-256-GCM'
  key: string
}
