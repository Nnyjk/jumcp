# 调研：固化候选多维度价值评分与闭环提效

背景：`jumcp` 原先的固化候选评分仅依赖 3 条启发式规则（10 分钟短段后半段递增、失败统一 `-2.0`、多令牌封顶 `6.0`），在真实使用中存在以下闭环收益问题：
- 一次性突发排查拿高分，跨天稳定复用的常规查询因每次间隔 >10 分钟得 0 分被丢弃；
- 按表名粗聚合，无法区分“固定 SQL 结构改字面量参数（高固化价值）”与“随机 ad-hoc 探索（低复用率）”；
- 缺少与已注册模板及 `template_run` 的闭环反馈（已固化对象重复上榜，且看不出“已固化但被绕过”）；
- 未纳入耗时/响应 token 成本，且未区分“探索试错后收敛成功（正收益）”与“持续失败走不通（负收益）”；
- 代表性入参盲取 `last_arguments`，可能抓到最后一次报错或跑偏的 SQL。

## 候选方案与对比

需求拆解为 4 个关键功能点：查询结构指纹（可模板化度）、多维价值与 ROI 评分、闭环覆盖反馈、代表性样例选取。

| 方案 / 参考 | 核心做法 | 契合方式 | 采纳 / 放弃理由 |
|---|---|---|---|
| ClickHouse `normalized_query_hash` & Workload Advisor（`system.query_log`） | 剥离 SQL 字面量生成规范化查询哈希，按结构聚合频次、执行耗时、扫描量，并用结构重复度筛选高收益物化视图/模板候选 | **借鉴设计** | 无法直接依赖上游 ClickHouse `system.query_log`（`jumcp` 面向任意上游 MCP，不能假定有系统表权限且 `preflight` 明确禁 `system.*`）；借鉴其“字面量擦除 → 结构指纹”思路，复用 `preflight::sql` 的词法扫描零新依赖实现 |
| Percona `pt-query-digest` / `pg_stat_statements` SQL Fingerprint | 将字符串/数字/IN 列表归一为 `?` 占位符，统计同指纹下的调用量、P95/均值耗时、错误率与代表性样例 SQL | **借鉴设计** | 外部 CLI/PG 扩展不可直接嵌入 Rust router；其指纹归一化规则与“保留最高频结构的代表性成功 SQL”可直接迁移到纯函数评分模块 |
| Agent Skill Crystallization / TraceCompiler（arXiv 25xx / Progressive Crystallization） | 基于历史执行轨迹度量 `Token 节省 + 错误/重试消除 + 吞吐/耗时收益`，过滤无收敛死胡同，并对已固化路径做命中/绕过观测与降级反馈 | **借鉴设计** | 论文侧重通用多步工作流编译（需 LLM 离线分析）；`jumcp` 坚持确定性、可复现的纯函数评分（不依赖外部模型），采纳其“试错收敛收益 + 成本维度 + 覆盖反馈”指标体系 |
| 直接改用 LLM 在线阅读审计流水打分 | 每次把窗口内审计日志喂给模型做价值排序 | **不适用** | 不可复现、延迟与 token 成本高、无法在管理台和后台静态审计中确定性回归测试；应由确定性多维评分给出结构化证据，再由审计 agent 决策 |

## 选定方案与取舍

1. **保持按对象聚合（`family + subject + upstream_id + upstream_tool`），叠加 SQL 结构指纹维度**：
   - 不改 `subject` 语义，保证 HTTP `/admin/tools/candidates`、`admin_tool_candidates` 与既有闭环流程向后兼容；
   - 对 SQL 族调用在词法层擦除字面量生成 `sql_shape_hash`（含结构归一文本），统计主结构占比（`dominant_shape_ratio`）、不同参数变体数（`distinct_variants`）与可模板化得分，识别“同结构反复变参”的高价值模板候选。
2. **多维度可解释评分（纯函数 `scoring::score`，输入新增 `now_ts` 与 `coverage`）**：
   - **跨周期复现与时间衰减（Recurrence）**：按自然日（UTC day）统计 `active_days` 与非单次调用的衰减频次，压低“单日一次性突发排查”，抬升跨多天稳定复现对象。
   - **连续调参 / 试错收敛（Refinement & Convergence）**：保留 10 分钟窗口内连续调参信号，但区分“同段内先错后通（试错收敛，计正收益）”与“未收敛持续失败（`unconverged`，按失败率扣分）”。
   - **结构可模板化度（Templateability）**：主结构占比高且存在多组不同参数字面量时加分；纯静态一字不差重复（适合缓存）亦给基础加分；完全发散的 ad-hoc 探索不加分并标 `ad_hoc_diverse`。
   - **成本与缓存收益（Cost）**：在 `upstream.rs` 补齐 `tool_call` 响应 `tokens` 估算，将 `elapsed_ms`（慢查询）与 `tokens`（大载荷）传入 `CallFact`，量化缓存与约束整形收益。
   - **复用广度（Breadth）**：保留多令牌封顶加分。
   - **已固化覆盖反馈（Coverage）**：装配层读取 `CapabilityStore`（已注册模板引用的表集合与状态）与窗口内 `template_run` 次数，标出 `uncovered` / `draft_exists` / `covered_bypassed` / `covered_active`；对 `covered_active` 降权（避免重复推荐），对 `covered_bypassed` 保留信号提醒排查模板检索/参数设计问题。
3. **结构化标记与代表性样例**：
   - 新增 `tier`（`high` / `medium` / `low`）、`actionable`（当前是否支持一键固化，SQL 为 true）、`signals`（稳定枚举标签，供 agent 与管理台直接消费）、`breakdown`（各维得分明细）及 `coverage`；
   - 新增 `sample_arguments`（优先取主结构最近一次**成功**调用的入参），保留 `last_*` 字段向后兼容；管理台预设优先使用 `sample_arguments`。

## 否决项记录

- **直接按 `sql_shape_hash` 取代对象聚合**：会把同一张表的微调查询（例如多选一列、改 `ORDER BY`）拆成多个碎片候选，稀释计数，也破坏前端与测试的 `subject` 契约，故否决。
- **在评分中隐式读取系统时钟**：违背纯函数与可复现测试原则；时间衰减以显式 `now_ts: i64` 参数传入。
