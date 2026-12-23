# 调研：`search_capabilities` 细粒度关键词拆分与相关性排序

背景：`jumcp` 原先的 `catalog::search` 仅对 `id` / `one_line` / `description` 做整串小写 `contains(&query)`，命中后按 `id` 字典序截断。实际使用中，agent 一旦传入多关键词（如 `"空气质量 站点 日均值"`、`"aqi daily site"`）或按表名/参数名/标签检索，极易返回 0 命中或把最相关的固化模板截断在 `limit` 之外。

## 候选方案与对比

需求拆解为 3 个关键功能点：中英文与代码标识符细粒度切分、多字段加权相关性排序、在动态 scope 过滤后的低延迟内存检索。

| 方案 / 现成实现 | 核心做法 | 契合方式 | 采纳 / 放弃理由 |
|---|---|---|---|
| Anthropic `tool_search_tool_bm25` / FastMCP `BM25SearchTransform` | 对工具名、描述、参数名、参数描述建字段加权 BM25（名称权重最高，描述次之，参数基础权重），按相关性返回 top-k | **借鉴设计** | Python/API 侧实现无法直接接入 Rust 服务端；其“多字段加权 BM25F + 仅返回轻量摘要不返回完整 schema”完全契合 `jumcp` 渐进发现契约 |
| `jieba-rs`（`cut_for_search`）+ 标识符拆分 + 轻量内存 BM25F | 用 `jieba-rs` 的搜索引擎模式把中文长词切为细粒度词项，同时对 ASCII 标识符按 `.`/`_`/`-`/`/`/camelCase/字母数字边界拆分，再在 scope 过滤后的可见集合上做字段加权 BM25F 排序 | **直接复用分词 + 借鉴 BM25F** | `jieba-rs` 是 Rust 生态最成熟的纯 Rust 中文分词库，无 C/C++ 外部依赖，`cut_for_search` 专为提高搜索召回设计；进程级 `OnceLock<Jieba>` 单次加载，对几十至数千条动态可见能力做内存 BM25F 耗时在亚毫秒级，完全守住“先按 scope 硬过滤再检索”的安全不变量 |
| `tantivy` + `tantivy-jieba` | 完整 Lucene 风格倒排索引引擎，内置 BM25 | **不适用** | `jumcp` 可见集按每次请求 `scope` 现查拼接（builtin ∪ SQLite managed ∪ 内存上游缓存），规模通常在数十到数千条；为小规模动态可见集引入 `tantivy`（数十个传递依赖、schema/writer/reader 生命周期复杂）属于过度设计 |
| SQLite `FTS5` | 在 `registry.sqlite3` 中建虚拟表做全文检索 | **不适用** | 内置工具与动态上游工具都不存在 `capabilities` 表中；使用 FTS5 会分裂检索源，破坏 `discovery.rs` 单一可见集口径，且内置 `FTS5` 默认分词器不支持中文词典切分 |
| 纯无词典 CJK bi-gram/单字 + 内存 BM25F | 不引入词典，直接对中文做 2-gram 与单字切分 | **部分借鉴（作为兜底/补充）** | 零体积开销，但在长中文短语下可能产生跨词伪 bigram；采纳 `jieba-rs` 作为主分词，同时保留原始词串与连续子串精确匹配加权，兼顾长词精度与未登录词召回 |
| `bm25` crate（crates.io） | 通用内存 BM25 稀疏向量/评分库 | **不适用** | 该 crate 面向单字段文档，不原生支持多字段加权（BM25F）与 `id`/`tags`/`tables`/`params` 分层权重及精确命中提升；BM25F 核心公式约 50 行纯逻辑，配合 `jieba-rs` 直接表达字段权重更清晰且避免再引入额外封装依赖 |

## 新增依赖说明（依赖整洁约束）

- **新增依赖**：`jumcp-server` 引入 `jieba-rs`（单一中文分词能力域）。
- **替代了什么 / 为什么现有依赖不够**：仓库现有依赖（`regex`、`serde`、`rusqlite` 等）均无中文分词能力，纯正则无法正确切分无空格中文短语（如 `"空气质量站点日均值"`）。`jieba-rs` 纯 Rust 实现、无系统库依赖、不与其他依赖功能重叠。

## 选定方案要点

1. **扩展 `Capability` 检索投影（保持对外契约兼容）**：
   - 补全 `tags`（从 `TemplateDef.tags` / `definition.tags` 投影）与 `tables`（SQL 模板经 `preflight::table_refs` 抽取）；
   - 检索覆盖 6 个加权字段：`id`（含归一化名 `.` ↔ `-` 与 `__` 拆分，权重最高）> `tags` > `one_line` / `tables` > `description` > `params`（参数名、描述、enum）与 `group`。
2. **多粒度分词管线**：
   - 标识符段按 `.`、`_`、`-`、`/`、`:`、空白切分，并拆 camelCase 与字母/数字交界（如 `aqi24h` → `aqi`, `24`, `h`），保留原复合标识；
   - 含 CJK 文本走 `jieba.cut_for_search(text, true)`，去除标点与高频停用词（如“的”、“查询”、“获取”、“the”、“get” 等仅在存在其它实词时过滤，避免纯停用词查询变空）；
   - 查询侧同时记录原始规范化串，用于精确/子串命中加权。
3. **OR 召回 + 覆盖度加权 BM25F 排序**：
   - 不再要求全部词项同时命中才返回（防止多写一个修饰词直接 0 命中）；
   - 综合 `BM25F 分数 × (基础系数 + 词项覆盖率加成) + 精确短语/ID 命中加成` 排序，同分时 `managed`（固化模板）略优先于泛化工具、再按 `id` 字典序保证稳定性；
   - `search_capabilities` 默认 `limit` 从 5 提升至 8（上限仍 50），每条命中新增轻量 `score`、`matched_terms`、`tags`（不含完整 schema），并优化 `search_capabilities` 工具描述引导 agent 传入多维关键词。
