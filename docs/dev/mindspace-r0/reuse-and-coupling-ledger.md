# Reuse & Coupling Ledger

基线：`c78171b74cdbe4b3860285ee9cf25080f61e2991`。分类：`REUSE`（原样复用）、`EXTRACT`（抽出原语/职责）、`REFACTOR`（改造接口并保持 legacy 行为）、`NEW`（新增）、`RETIRE`（清理）。

## 1. 总原则

- `leveler-memory` 是已被 362 项本地确定性测试背书的**通用 Memory 执行引擎**，不推倒重写。MindSpace 复用它成熟的队列、租约、恢复、索引、权限、遗忘原语。
- 知识管理语义（MKP 对象、Vault、Proposal、Revision、Obsidian 兼容、来源/附件、图谱、ACL）归 `capabilities/leveler-mindspace`，不进入 `leveler-memory` 的 legacy 路径，也不进入 Runtime/Coding Domain。
- 改造优先做“参数化 + 抽取”，不做复制粘贴；任何 legacy 行为变化必须有双测试与回归证据。

## 2. 逐模块台账

| 模块/文件 | 分类 | 保留/抽取内容 | 改动范围 | 依赖方向 | 风险 | 验证要求 |
| --- | --- | --- | --- | --- | --- | --- |
| `capabilities/leveler-memory/src/sqlite_journal.rs` | REUSE | WAL/TRUNCATE 选择、网络 FS 判定、每主机 DB 路径、busy retry | 无逻辑改动；MindSpace state/index 直接复用 | mindspace → memory | 低 | 现有单测 + MindSpace 独立 DB 冒烟 |
| `src/storage.rs` | REFACTOR | `for_namespace` 的“按稳定命名空间隔离”语义；`scoped` 保留 | 抽出 `ScopeLayout`（state db / inbox / archive / index / manifest 可选），legacy 默认保持原布局；`for_namespace` 行为不变 | mindspace → memory | 中（路径兼容） | legacy storage/namespace 测试；MindSpace 布局测试 |
| `src/scope.rs` | REFACTOR / EXTRACT | `content_hash`、有界 manifest 渲染与预算、donate/排除账本、路径安全校验、初始化 | 抽出 `ManifestBudget`/bounded render 与 `ExclusionLedger` 原语；保留 legacy `MEMORY.md` 渲染不变；MindSpace 另用自身 index/home 生成器 | mindspace → memory | 中（manifest 格式回归） | `scope_tests` 全绿；新增预算/排除契约测试 |
| `src/schema.rs` + `src/index.rs` + `src/chunker.rs` | REFACTOR + REUSE | Markdown 分块、FTS5 同步、索引重建/删除、reindex claim、路径归一化 | 引入 schema 版本迁移与可插拔分词/查询构造（ASCII+CJK bigram）；legacy 保持相同默认行为并新增测试；MindSpace 使用共享 chunk/FTS 机制（带 space 过滤表） | mindspace → memory | 中（索引重建） | 现有 index 测试 + 新增 CJK 检索测试 + 重建/损坏恢复测试 |
| `src/query_expansion.rs` | REFACTOR | 保留旧 `extract_keywords` 语义 | 增加双语 token 提取（CJK bigram/run + ASCII 词）；旧函数行为不变 | mindspace → memory | 低 | 旧单测 + 新中文/混合检索测试 |
| `src/recall.rs` | EXTRACT | 有界 excerpt 读取、路径安全、预算 | 抽出通用 bounded excerpt + safe path；legacy `recall_topic_excerpts` 保留供旧 `/memory`/review 使用，新 review 搜索接 MindSpace 索引 | app → memory；mindspace 可复用 excerpt 原语 | 低 | legacy recall 单测；MindSpace 搜索证据 |
| `src/capture_transcript.rs` | REUSE | 完整保留压缩算法与预算 | 无 | app/memory2 → memory | 低 | 现有单测 + 集成 |
| `src/capture_store.rs` | REFACTOR / EXTRACT | 持久队列/游标/租约/失败分类/孤儿采纳/幂等 commit/revision fence/隔离/归档扩展点 | 1) 参数化 `EngineScope { state_db, scope_key, layout }`，支持单 state DB 内多 Space；2) 观察文件渲染可插拔（legacy v2 默认，MindSpace MKP observation）；3) 表结构加 `scope_key` 维度或独立前缀表，迁移保持 legacy 行兼容；4) 保留旧 `open(scope_dir, scope)` 适配器 | mindspace → memory | 高（核心状态机） | 现有 `capture_store_tests` 全绿 + 新多 scope/破损/恢复测试 |
| `src/capture_eligibility.rs` | REUSE | 逐 turn 准入区间规划 | 无 | app → memory | 低 | 现有单测 |
| `src/capture_model.rs` | REFACTOR | 抽取输出契约解析/拒绝/清洗模式 | 保留 v2 不变；新增带版本枚举/v3 结构（MKP 来源/证据等级字段）供 MindSpace；不改变旧 schema | app/mindspace → memory | 中（模型协议兼容） | v2 回归 + v3 schema/解析测试 |
| `src/consolidation.rs` | REFACTOR / EXTRACT | `ScopeLease`（owner/expiry/generation/PID 存活）、claim 快照、确定性 operation_id、durable plan + hash 冲突、resume/reconcile、幂等 archive | 抽成共享 `coordination`/`operation journal` 模块；legacy Dream 委托它；MindSpace Dream 用同一租约/审计/恢复状态机但提交产物是 **Proposal**（`ProposalStore` + `KnowledgeCommitAuthority`）而非直接改 topic | mindspace → memory | 高（锁/恢复语义） | legacy `consolidation_tests` 全绿 + 新 lease fencing/崩溃/并发测试 |
| `src/batch_dream*.rs` | REUSE（legacy）/ EXTRACT（读取原语） | 手动批量整理全链路保留；catalog/outline/read-range/session 原语可被 MindSpace 批量提案复用 | 暂不在 R1 改；R2/R4 如需批量提案，抽取 `batch_dream_outline/io/session` 的通用部分，不复制搜索/预算逻辑 | mindspace → memory | 中 | legacy batch 测试；抽取后共享测试 |
| `src/dream_lock.rs` | RETIRE | 仅 `is_process_alive` 仍被使用 | 先把 `is_process_alive` 移入 `coordination` 并加测试，再移除旧文件锁/marker 代码（无生产调用） | memory 内部 | 低 | 进程存活单测；全仓 grep 无引用 |
| `src/observation.rs` | RETIRE | 无（仅遗留遥测类型，无生产者） | 删除或替换为真实检索/维护指标；不得保留 vector/hybrid 虚假字段 | memory 内部 | 低 | 编译/测试；无引用 |
| `src/maintenance.rs` | EXTRACT / REFACTOR | tombstone 先写→再删、hash 证据绑定、quarantine、排除账本、GC、活跃 lease 保护 | 抽 `TombstoneLedger` 语义；MindSpace 增加 node/revision/source 级 forget 与 Privacy 清理（删除版本 blob/派生索引）；legacy `MaintenanceStore` 保持 API | mindspace → memory | 中（数据删除） | legacy forget/GC 测试 + MindSpace 隐私清理/复活抑制测试 |
| `src/access.rs` + `src/access_policy.rs` | EXTRACT / REFACTOR | 路径归一化、symlink 拒绝、containment、原子写、读快照、manifest 刷新 | 抽出路径安全与原子写 helper；`MemoryAccess` 保持 legacy；MindSpace 新建 `VaultAccessPolicy`：Node/Proposal 写、CAS exchange、受管路径模型工具禁写；不沿用 topic 分类 | app/tools/mindspace → memory | 高（安全/并发） | legacy access 单测 + MindSpace CAS/竞争/逃逸测试 |
| `src/browse.rs` | REFACTOR（future） | 有界目录遍历、symlink 校验 | MindSpace 需 Node 列表/搜索而非 topic 列表；仅复用安全遍历函数 | mindspace → memory | 低 | 新 browse 测试 |
| `src/topic_reads.rs` | REUSE（legacy） | 使用度统计模式 | 无（MindSpace 可建自身 node 访问统计） | legacy | 低 | 现有测试 |
| `src/clock.rs` / `src/text_utils.rs` | REUSE | 可注入时钟、UTF-8 截断等 | 无 | mindspace → memory | 低 | 现有单测 |
| `src/config.rs` | REUSE（legacy） | Rollout 与预算值模型 | 不改；MindSpace 新配置在 app config / mindspace crate | app/mindspace | 低 | 配置单测 |
| `capabilities/leveler-memory/tests/*`、`src/*_tests.rs` | REUSE | 362 项基线 | 保留；新增共享引擎/租约/索引双后端测试 | — | — | 基线必须继续 PASS |

## 3. 新增与产品层台账

| 位置 | 分类 | 职责 | 依赖方向 | 风险 | 备注 |
| --- | --- | --- | --- | --- | --- |
| `capabilities/leveler-mindspace`（新 crate） | NEW | MKP V1 类型与校验、Space 注册表、Vault 读写/对账/监听、Node 身份与关系投影、Revision 存储、Proposal 状态机与 Knowledge Commit Authority、Source/附件解析、Graph 查询、AccessPolicy/ACL 字段、维护/健康检查 | → `leveler-memory`（共享引擎原语）、`leveler-core`（如需要 sanitize/时间，待 R1 评估）；不得依赖产品/App/Desktop | 中高 | 在 `.leveler/architecture-boundaries.json` 注册；可选能力，不被 Runtime 核心依赖 |
| `products/codeleveler/leveler-app/src/mindspace/*`（新） | NEW | 进程侧 MindSpace Runtime：配置、后端路由、worker slot、模型调用编排（Capture/Dream 产出 Proposal）、调度、状态/UI 投影 | → `leveler-mindspace`, `leveler-memory`, `leveler-model`, `leveler-storage` | 中 | 复用现有 worker/lease/cancel 模式；不复制 Capture/Dream 状态机 |
| `products/codeleveler/leveler-app/src/memory/*` | REFACTOR（最小） | 抽出 provider 路由/公共 worker 助手；legacy Runtime 行为保持 | 内部 | 中 | 不得让 MindSpace 改变 legacy 行为；路由保证单一后端 |
| `products/codeleveler/leveler-app/src/interactive/review_memory.rs` | REFACTOR | review 只读查询按 active backend 路由；保留“历史上下文、非当前证据”契约 | app → memory/mindspace | 低 | legacy `memory_search` 回归保留 |
| `domains/coding/leveler-tools/src/memory_access.rs` | REFACTOR | 后端无关窄接口；MindSpace 受管 Vault 禁止模型 file-tool 直写，改走 Proposal 工具/命令 | tools → memory/mindspace 契约 | 中 | 不能把审批权交给模型或工具描述 |
| `products/codeleveler/leveler-client-protocol/src/mindspace.rs`（新） | NEW | `UiMindspace*` DTO、typed commands/events（Space/Node/Proposal/Graph/Health） | 独立 wire 定义，由 app 映射 | 中 | 复用 `query_id`/`session_id`/`CommandId` 模式；不暴露路径写命令 |
| `products/codeleveler/leveler-tui` | NEW/REFACTOR | `/memory` 增加提案审核/知识空间模式或新命令；沿用 overlay 交互 | → protocol | 中 | 客户端不做状态机；只展示 runtime 投影 |
| `products/codeleveler/desktop` | NEW/REFACTOR | 一级入口「知识空间」；审核/预览/差异/图谱（图谱后续）；沿用 memory-action 泵与未知结果规则 | → protocol | 中 | 不得在 Client 内置 Proposal 状态机 |
| `products/codeleveler/leveler-cli` | REFACTOR/NEW | `leveler mindspace` 诊断/管理命令；`memory` 命令保留 | → app | 低 | 不偷换旧 `memory` 语义 |
| `products/codeleveler/leveler-cli/src/desktop_bridge.rs` | REFACTOR | allowlist 增加 MindSpace typed 命令并严格校验字段/长度/ID/哈希 | internal | 中 | 防止任意命令透传 |
| `products/codeleveler/leveler-server` | 保持 | 本轮不加 HTTP memory/mindspace 管理面；保持启动恢复钩子 | 无 | 低 | 云端/HTTP API 明确列入 future contract，不在 R1 偷加 |
| `domains/coding/leveler-agent/src/executor.rs` | REUSE（最小） | 复用 `PromptSource` session-prefix 注入模式；MindSpace 新 Knowledge brief 来源 | 不改 runtime loop | 低 | 不可把模型自由文本当控制流 |

## 4. 旧系统耦合与历史包袱清单

| 耦合/包袱 | 位置 | 处理 | R1/R2 |
| --- | --- | --- | --- |
| 目录布局硬编码（`topics/`, `observations/_inbox/`, `archive/`, `MEMORY.md`） | `scope.rs`, `capture_store.rs`, `consolidation.rs`, `access_policy.rs`, `maintenance.rs`, `browse.rs` | 参数化 `ScopeLayout` / path policy；MindSpace 使用独立 Vault 与 state 布局 | R2 前完成基础抽取 |
| `TopicOperation` 与 Dream 提交绑定 | `consolidation.rs` | 抽租约/operation journal；保留 legacy 提交；MindSpace 产 Proposal 后由 Commit Authority 应用 | R2 |
| `capture_store` 一库一 scope | `capture_store.rs` | 增加 `scope_key` 与显式 DB 路径；旧 `open(scope_dir, scope)` 适配器保持 | R2 |
| 观察文件 v2 frontmatter schema | `capture_store.rs::render_observation`, `capture_model.rs` | 保留 v2；MKP 观察 schema v3/版本化，不破坏旧文件恢复/解析 | R2 |
| `MEMORY.md` 生成与全局进程预算 | `scope.rs`, `memory/mod.rs` | legacy 保留；MindSpace 自带 brief；不共享全局可变配置单例给新系统（R1 规避该坑） | R1 |
| 进程内读取快照（不跨进程/非原子） | `access_policy.rs` | MindSpace 用持久化 Revision/base hash + 原子 exchange 协议；legacy 不动 | R1 |
| 路径级 tombstone | `maintenance.rs` | MindSpace 增加 node/source/revision 级 tombstone + 内容指纹抑制 + Privacy 清理 | R1/R2 |
| `dream_lock.rs` 文件锁 | `dream_lock.rs` | 无生产调用，RETIRE；仅迁移 `is_process_alive` | R1 |
| `observation.rs` 遗留向量遥测 | `observation.rs` | 无生产者，RETIRE | R1 |
| `MemoryIndex::search_fts` 无生产调用 + 中文不可用 | `index.rs`, `query_expansion.rs` | 共享索引接入真实检索入口 + CJK 分词；索引 schema 迁移可重建 | R1/R2 |
| `MemoryStorage::for_namespace` 无生产消费 | `storage.rs`, `tests/namespaces.rs` | 保留 API 与测试；MindSpace Space 路由不依赖它作为 vault 布局，只借鉴隔离原则 | R0 记录 |
| 旧 Dream 直接改 topic、无审批/版本 | `consolidation.rs` | MindSpace 不继承该写入方式；全部经 Proposal/Commit Authority（低风险策略自动通过）+ Revision | R2 |
| 全局 scope 不被 Dream 整合 | `consolidation.rs`, `app/memory/dream.rs` | legacy 限制记录；MindSpace Space 统一模型规避（每个 Space 有自己的 Dream 范围） | R2 |
| extract vendor 扫描/凭据脱敏 | `sanitize_model_visible` 调用点 | MindSpace 所有模型输入/输出、观察、提案内容保持 sanitization；Vault 写入前再次检查 | R1/R2 |

## 5. 明确不复用/不引入

- 不把旧 `~/.leveler/memory/` 的 topics/observations/MEMORY.md 自动导入 MindSpace（Clean Start）。
- 不复用“模型直接写 topic”的编辑模式作为 MindSpace 受管知识写入。
- 不引入新通用契约 crate / trait 层；不引入 PostgreSQL/Redis/Kafka/向量数据库/嵌入服务。
- 不为 MindSpace 创建独立桌面应用或独立 Runtime；不修改 `runtime/` 核心与 Session/Tool/Approval 机制。
- 不把 MindSpace 权限/审批塞进产品 Permission Mode 的语义里：Permission Mode 控制工具执行，MKP Proposal/AccessPolicy 控制知识共享与提交。

## 6. 基线保护网

R1 开始前冻结基线（本 R0 已记录）：
- `cargo test -p leveler-memory`（257 项）
- `cargo test -p leveler-app --test memory_integration`（28 项）
- `cargo test -p leveler-app --test memory_disabled_integration`（3 项）
- `cargo test -p leveler-tui --lib memory`（38 项）
- `cargo test -p leveler-cli --test memory_commands`（4 项）
- `cargo test -p leveler-app --lib memory`（24 项）
- `cargo test -p leveler-app --test manual_review memory`（2 项）
- `./dev arch`

任何共享模块重构必须以这些全绿作为第一步门禁，再跑新增 MindSpace 测试。
