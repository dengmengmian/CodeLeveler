# R0-A 现有 Memory Engine 与接入链路源码审计

审计基线：`main` @ `c78171b74cdbe4b3860285ee9cf25080f61e2991`（tree `66989b25cfe3bbb15a6594ef8754ec12d38bca81`）。以下结论均来自实际源文件阅读，不以 README 或文件名为依据。

## 1. 现有系统全貌

```text
会话消息（sessions.db 持久化消息行）
   │  turn settled（user / chat）
   ▼
app: MemoryRuntime (products/codeleveler/leveler-app/src/memory/mod.rs)
   │  freeze_latest_capture_admission → sessions.db turn 记录
   │  plan_capture_admissions → enqueue（持久游标）
   ▼
capture_store.rs ── claim(lease 5m) → capture_transcript.rs 压缩 → app capture.rs 强制工具调用
   │                       record_memory_observations
   │ commit（不可变观察文件 + outcome + captured_cursor + revision）
   ▼
observations/_inbox/<session>__tXXXXXX-XXXXXX__nXXX.md
   │
   ├─ (workspace scope) ConsolidationStore（Dream，consolidation_lock，6h lease）
   │      claim 快照 → consolidation_input(观察+topics) → app dream.rs 强制工具调用 record_memory_plan
   │      → 持久 plan_hash/consolidation_topic_changes → 写 topics/*.md → archive/ → index → MEMORY.md
   │
   ├─ (workspace scope) BatchDreamStore（手动读-改-写批次，共用 consolidation_lock）
   │      catalog/read_range/search → BatchPlan 持久 → stage 写入 → 发布 → 归档
   │
   ▼
topics/*.md + MEMORY.md（生成） + index.sqlite（chunks + contentless FTS5） + memory_state.sqlite
   │
   ├─ 普通 Agent：prompt 注入有界 MEMORY.md 索引；file tools 经 MemoryAccessPolicy 读写 topic
   └─ Review Agent：read-only 工具 `memory_search` → recall.rs（读 MEMORY.md + topics，分词打分）
```

## 2. 逐模块审计表

分类使用 `REUSE / EXTRACT / REFACTOR / NEW / RETIRE`；“复用建议”与推荐架构一致。

### 2.1 `capabilities/leveler-memory`（leaf crate，`allowed_internal = []`）

| 源码位置 | 核心职责 | 依赖 | 状态归属 | 已验证能力 | 当前限制 | 复用建议 | 需改动接口 | 风险 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `Cargo.toml` | crate 元数据与依赖 | blake3, chrono, dunce, fs2, regex, rusqlite(bundled), serde, serde_json, tempfile, thiserror, tokio, tracing, unix: libc/nix, windows: windows/windows-sys | 无内部依赖 | 无内部依赖、可独立编译 | 无 `leveler-core` 依赖（时间/UUID 由调用方注入或自建） | REUSE | 增加 MindSpace 作为其消费者（不改自身对外方向） | 低 |
| `src/lib.rs` | 公开模块与导出集合 | 全部子模块 | — | 公开 API 边界稳定 | 导出面大，包含 legacy 类型（`MemoryStorage::for_namespace`、`observation` 等） | REFACTOR（收口 legacy 可见性） | 新增共享协调/布局模块导出 | 中（API 兼容） |
| `src/storage.rs` | 两个 scope 目录与 manifest 路径、`for_namespace` 哈希隔离、`/remember` 归一化写入 | `scope` | 文件路径布局 | `for_namespace(root, ns)` 以 `blake3(ns)` 隔离在 `root/namespaces/<hash>/{global,local}`，身份字节不解释为路径；`scoped` 支持临时工作区；`save_remember_note` 64KiB 上限 | `for_namespace` 仍保留 legacy `global/local` 语义；仅测试消费，无生产消费者；workspace 身份来自外部 `workspace.rs` | REUSE（`for_namespace` 的命名空间隔离思路）；REFACTOR（抽出 Scope 布局契约） | 为 MindSpace 提供显式 `ScopeLayout`（state db / inbox / archive / index），不把 vault 当 scope 根 | 中 |
| `src/scope.rs` | scope 初始化、目录/符号链接校验、`MEMORY.md` 生成与预算、排除账本、topic/observation 摘要解析、state DB 基础表 | rusqlite, `sqlite_journal`, `topic_reads` | scope 目录 + `memory_state.sqlite` | 只允许 local 非网络 FS 的共享协调；manifest 硬上限 16 KiB / 512 项 / 描述 512B；两档渲染（titled + slug tail + omitted 计数）；只读未提交观察显示规则（committed hash 校验）；按读取次数排序 | 入口固定为 `topics/`、`observations/_inbox/`、`archive/`；`MEMORY.md` 是面向模型索引，不是知识网络；`summary` 只取首标题/首段，无 frontmatter 解析 | REFACTOR / EXTRACT：抽出“有界清单渲染与预算”与“排除账本”原语；legacy manifest 保持兼容 | 抽取 `ManifestBudget`/bounded render、`content_hash`、路径安全校验，不固定 `topics/` 子系统 | 中 |
| `src/schema.rs` | index.sqlite schema：`meta`、`chunks`、contentless `chunks_fts` | rusqlite | `index.sqlite` | `SCHEMA_VERSION=1`；无 vector 表；仅词法检索 | contentless FTS5 默认 `unicode61` 分词；CJK 连续文本被当作整 token（见 §4.4 实测） | REFACTOR | 增加版本化迁移与 CJK-aware 分词/查询构造；MindSpace 可共用 chunk 索引机制 | 中 |
| `src/index.rs` | `MemoryIndex`：Markdown 分块入库、FTS5 查询、按 source 过滤、路径删除、reindex claim | `chunker`, `query_expansion`, `schema`, `sqlite_journal` | `index.sqlite` | `reindex_content` 事务替换/删除 chunk 并同步 FTS；`path_key` 归一化 `/` 与 Windows 前缀；`search_fts` 仅 OR 关键词；`try_claim_reindex` 锁 | **无任何生产调用点**（仅测试调用 `search_fts`/`MemoryIndex`）；`search_fts` 不处理 CJK；无 rank 阈值 | REUSE（作为唯一词法分块检索底座）+ REFACTOR（接入中文分词/查询，开放给 MindSpace 与 legacy） | `reindex_content` 已可接受正文；需加可选 tokenizer/schema v2，`MemoryIndex` 或为 MindSpace 增加带 space 过滤的索引表 | 中 |
| `src/chunker.rs` | Markdown 结构分块（header 栈、代码块上下文、段落切分、overlap） | `config` | 无状态 | 单测覆盖 chunk hash、header context、code fence、多字节边界内的 chars 切分 | 按字符数而非 token；超长无空格文本的切分以字符计数 | REUSE | 无（或在 R2 增加 CJK 友好的 token 估算，语义不变） | 低 |
| `src/query_expansion.rs` | 英文停顿词过滤 + ASCII 小写关键词 | 无 | 无状态 | 仅 ASCII 词；`split(!is_alphanumeric)` 对中文整段不切 | 无法服务中文查询；无同义词 | REFACTOR（保留旧函数行为，增加双语分词） | 新函数 `extract_terms`（ASCII word + CJK bigram） | 低 |
| `src/recall.rs` | Review 用有界词法 recall：解析 `MEMORY.md` 行 → title/description/path 打分 → 读 topic 前若干行摘要 | `scope` | 只读文件 | 默认 3 topics / 1200B excerpt / 6000B total；CJK bigram；防路径穿越与 symlink；缺失 scope 返回空；workspace 优先 | 依赖手工正则解析 manifest 文本格式；只看 manifest 命中，内容仅取首个匹配窗口；不是全文检索；仅 review 工具使用 | EXTRACT（保留有界摘录与路径安全）；REFACTOR 数据源改为 MindSpace 索引/节点 | 抽出 `safe_topic_path` 思路与 excerpt 截断；不依赖 manifest 文本格式 | 中 |
| `src/capture_store.rs` | 持久 Capture 队列：会话游标、range 入队/跳过、租约 claim、幂等 commit、失败重试/终态、崩溃恢复（孤儿文件采纳/隔离）、观察文件标记、索引/清单收敛 | `scope`, `storage`, `sqlite_journal`, `index`, `maintenance`, `clock` | `memory_state.sqlite` + `observations/_inbox` + `archive/` | 状态版本 4；确定性 job id `cap_{blake3[:24]}`；5 分钟租约；attempt 上限语义由调用方；同 job 不同 outcome hash 冲突；文件先写后 outcome 提交；崩溃后完整文件集可自动采纳；哈希漂移/缺失隔离；revision fence 防旧 manifest 覆盖新写入；单事务 IMMEDIATE 序列化 | 表名/目录绑定固定（`capture_*`, `observations/_inbox`）；observation frontmatter 固定 v2 schema（`type/topic_hint/keywords/aliases/...`）；每个 DB 单 scope（同库多 Space 需 scope key）；`MAX_RECOMMIT` 4096、`MAX_OBSERVATIONS` 128 等硬上限；单 worker claim per session | REFACTOR / EXTRACT：作为唯一 Capture 队列与恢复实现；按 `(state_db, scope_key)` 参数化 | 增加 layout/scope_key；观察文件渲染支持 MKP 元数据或可插拔 renderer；保留现有 API 适配层 | 高（核心状态机，必须有完整 legacy+MindSpace 双测试） |
| `src/capture_model.rs` | 抽取输出契约：schema、解析、字段清理/截断、`CAPTURE_PROMPT_VERSION` | serde, serde_json | 无状态 | 强制工具调用 schema；`deny_unknown_fields`；拒绝越界 statement；可选字段截断；控制字符清理；确定性 fixtures | 观察类型仅 4 类；无来源/证据等级字段；prompt version 全局常量 | REFACTOR（版本化 schema；v2 保持 legacy 行为） | 新 `capture_model_v3` 或带版本枚举，不破坏 v2 测试 | 中 |
| `src/capture_transcript.rs` | 将持久化 turn 压缩为有界 transcript（512KiB/512 项基础，分层截断工具结果/参数，省略中间步骤） | serde_json | 无状态 | 预算可配置但有下限；保留 user/assistant/tool/image 摘要；统计 condensation | 只处理 `TranscriptItem`，不决定哪些消息可入证据（在 app `transcript.rs`） | REUSE | 无 | 低 |
| `src/capture_eligibility.rs` | 将每 turn 的准入决定规划为 Enqueue/Skip 连续区间；Unknown 停住 | `capture_store` | 无状态（决策由 session DB 持久化） | 暂停/关闭/历史 turn 不回溯捕获；崩溃漏写入不误 skip；区间合并 | 依赖调用方按 turn 顺序提供 admission | REUSE | 无 | 低 |
| `src/consolidation.rs` | Dream 持久生命周期：scope 单例锁、claim 快照（最多 512 观察+手动 inbox）、自动触发合并、shadow 评估、计划 CAS/持久化、写主题、归档观察、崩溃恢复、索引/清单收敛、证据引用校验 | `access_policy`, `index`, `storage`, `scope` | `memory_state.sqlite`（`consolidation_*`） | 租约 owner/generation/expiry + PID 存活；过期租约按 generation 失效；claim 不可变；计划 hash 冲突拒绝；崩溃后 `resume_planned` 幂等续跑；archive 复制幂等；pending 处理手册备注 | 计划类型硬绑定 `TopicOperation` 与 `topics/*.md`；`apply_and_archive` 直接写主题，无 Proposal/审批/历史版本；只处理一个 scope；claim 取前 512 条（不是全量）；manifest 与 index 引用 `MemoryScope`；plan content 保存全文于 SQLite，无 revision 历史 | EXTRACT / REFACTOR：抽出（1）`ScopeLease`/generation/liveness，（2）`Operation`/claim 快照/durable-plan/恢复/归档通用生命周期；legacy 计划与提交保留；MindSpace Dream 产出 Proposal 而非直接写主题 | 设计通用 `LeaseCoordinator` + `OperationJournal`；为 MindSpace 提供 `ProposalStore` 复用上述原语；不能复制一份 lease 状态机 | 高 |
| `src/batch_dream.rs` / `batch_dream_plan.rs` / `batch_dream_commit.rs` / `batch_dream_session.rs` / `batch_dream_recovery.rs` / `batch_dream_catalog.rs` / `batch_dream_outline.rs` / `batch_dream_io.rs` / `batch_dream_control.rs` | 手动批量整理：catalog 分层（256KiB 上限）、read_topic/read_range/search/list 动作、Plan（patch/insert/replace_section/create/update_description）、状态持久与 stage 发布、冲突 blocked/recover、单 note 最多 defer 3 次 | `access_policy`, `index`, `scope`, `consolidation` 锁 | `memory_state.sqlite`（`batch_dream_*`）+ `.batch-dream-*` stage | 每批 ≤20 notes/256KiB；每日/轮次预算由 app；规划前必须读；base hash/依赖 hash；失败只 defer 自身 notes；恢复 blocked 不吞并其他 notes；regex 大小/数量/命中上限 | 同样是 topic 布局与 `BatchPlan`；复用 `consolidation_lock`；与 Dream 同 scope 串行；架构与模型调用在 app `memory/batch.rs`（480KiB 请求上限、32k 输出、2 次 repair/truncation） | REUSE（legacy 批量整理）；EXTRACT（catalog/outline/range/session 读取原语，MindSpace 如需批量提案可复用） | 若 MindSpace 复用，抽取不依赖 `topics/` 的 catalog/outline/read-range 层 | 中 |
| `src/dream_lock.rs` | 旧式文件互斥 `.dream-mutex` + `.dream-consolidated` 标记；`is_process_alive` 实现 | nix/windows | 文件锁 | 原子 `create_new`、token 校验、stale PID 回收、legacy `.dream-lock` 只读兼容 | **生产代码无任何消费者**：除 `consolidation.rs` 引用 `is_process_alive` 外，`DreamLock`/`sessions_since`/marker 无调用；真实权威锁是 SQLite `consolidation_lock` | RETIRE（保留并迁移 `is_process_alive` 到共享协调模块；清理测试后删除） | 把 `is_process_alive` 移到 `coordination`；移除 `dream_lock` 模块 | 低 |
| `src/observation.rs` | 遗留检索/监听遥测类型（`MemoryObservationSink`、`MemorySearchObservation` 含 vector/hybrid 字段） | 无 | 无状态 | 仅有类型定义与 noop sink | **无任何生产生产者/消费者**（全仓 grep 仅本文件）；包含 `Vector`/`EmbeddingFallback` 等已放弃能力字段 | RETIRE | 删除或若需要遥测则换成 MKP/真实检索指标（不伪造 vector 字段） | 低 |
| `src/maintenance.rs` | 只读状态投影、基于 hash 的 Forget（tombstone 先写、再删文件）、tombstone 对账、quarantine、GC（archive/job retention）、schema hardening | `access_policy`, `index`, `scope` | `memory_state.sqlite` | tombstone 绑定精确 BLAKE3；文件与 tombstone 不一致时不删并 quarantine；活跃 Dream lease 时拒绝 forget/GC；隐私/用户请求等 reason 记录；tombstone 先于 unlink 保证崩溃安全；索引/清单排除 | forget 只识别 `topics`/`observations`/`archive` 路径类别；没有 Node/Revision/Proposal 概念；archive 保留默认 30d、job 14d；`ForgetReason::Privacy` 未做版本块清理 | EXTRACT / REFACTOR：保留 tombstone→unlink、hash 证据、排除账本、quarantine 思路；MindSpace 增加 node/revision/source 级遗忘与隐私清理 | 通用 `TombstoneLedger` / `ForgetPlan`；MindSpace 不使用 legacy 路径分类 | 中 |
| `src/access.rs` / `src/access_policy.rs` | 普通 file tools 的 Memory 访问策略：路径分类、containment、symlink 拒绝、读取快照、原子写、写前读校验、manifest 刷新、删除 topic | `scope`, `topic_reads` | 内存 snapshot map（per-process）+ 文件系统 + state DB 锁 | `Outside/Manifest/Topic/Observation/ArchivedObservation/Nested/Protected`；无 `..`/绝对路径逃逸；`O_NOFOLLOW` + `O_NONBLOCK`；写 temp + fsync + rename / persist_noclobber；写 topic 前需同进程读过且 hash 未变；写操作持 state DB IMMEDIATE 事务与 Dream 串行；manifest 失败回滚文件；草稿观察只允许新建不可改 | 快照不跨进程/不持久；CAS 检查与 rename 之间存在 TOCTOU，且外部编辑器（Obsidian）不遵守 state DB 锁；只能写 `topics/*.md`/`observations/_inbox/*.md`；语义为“保留最后快照”，不能防护外部并发覆盖 | REFACTOR / EXTRACT：基础路径安全与原子写原语可复用；MindSpace 需要新的 Vault 策略（CAS exchange、Node 身份、Revision、Proposal 写路径） | 抽出路径归一化/符号链接/原子写工具；MindSpace 新建 `VaultAccessPolicy`，不复用 topic 分类 | 高（安全与数据完整性） |
| `src/storage.rs::MemoryStorage::for_namespace` | 以 namespace 哈希隔离 `global/local` 存储 | `scope` | 路径布局 | 测试验证不同 namespace 会话/游标/note 隔离 | 仍创建 `topics`/`observations` 等 legacy 布局；不是 vault 路径契约 | REUSE 思路 | MindSpace Space 隔离复用“哈希/ID 寻址而非路径解释”原则，但 state 路径由 Space 注册表决定 | 低 |
| `src/topic_reads.rs` | topic 使用次数账本，压缩索引排序 | rusqlite | `memory_state.sqlite` | 只统计 tool-facing read；失败降级为空；100ms busy timeout 不阻塞读 | 绑定 topic 路径；表在 state DB | REUSE（legacy）；EXTRACT（使用度指标思路） | MindSpace 可建 node_view 统计表，不伪造 | 低 |
| `src/browse.rs` | 浏览文件枚举（global + workspace），受 100k 目录项/10k 文件上限；隐藏排除项；按 use/新→旧排序 | `scope`, `topic_reads` | 只读 FS + state | symlink/containment 校验；manifest/topics/observations 排序与 manifest 一致；拒绝超大目录 | 布局固定 legacy | REFACTOR（MindSpace Vault 浏览改为通用节点列表/搜索） | 复用安全遍历函数 | 低 |
| `src/sqlite_journal.rs` | 按文件系统选择 WAL / TRUNCATE；网络 FS 每主机独立 DB 文件名；busy retry | nix/libc/windows-sys | DB 文件 | 单测覆盖网络 FS 识别与 WAL 转换；TRUNCATE 避免 NFS mmap shm 问题 | 共享协调写锁在 NFS 不等价于本地可靠锁；使用 per-host DB 只避免损坏不提供跨机一致 | REUSE（MindSpace state/index 复用同一 journal 策略） | 无 | 低 |
| `src/clock.rs` / `src/text_utils.rs` | 可注入时钟；UTF-8 截断、Markdown header 判定等 | 无 | 无 | 测试覆盖 | 计时用秒级 Unix；无毫秒精度 | REUSE | 如需 revision 时序可扩展 ISO8601 字段，但 lease/expiry 仍用 i64 秒 | 低 |
| `src/config.rs` | `MemoryRollout`（off/record_only/shadow/active）、`MemoryConfig` 控制项与默认值 | serde | 配置值 | 默认 `Active`；rollout 逐级 restrict；各类 `can_*` 权限判断 | 旧 Memory 专属键；无 MindSpace 配置 | REFACTOR / NEW（MindSpace 自有配置，不与 legacy 键混用） | `MemoryConfig` 保持兼容；MindSpace 配置在 app config + mindspace crate | 低 |

### 2.2 产品与领域接入（CodeLeveler）

| 源码位置 | 核心职责 | 状态归属 | 已验证能力 | 当前限制 | 复用建议 |
| --- | --- | --- | --- | --- | --- |
| `products/codeleveler/leveler-app/src/memory/workspace.rs` | Workspace 身份：git origin URL 归一化 `org/repo`，否则 canonical cwd；slug + blake3 前 8 位；`/tmp` 等临时目录为 ephemeral | 文件系统命名 | 单测：remote URL 归一化、同仓稳定、不同 remote 隔离、临时 cwd 无 workspace memory | 依赖外部 `git` 子进程（找不到 git 则回退路径）；身份是字符串 hash 目录，无持久 Space 记录；移动非 git 目录会换身份 | EXTRACT（Workspace→Space 映射复用 Git 身份归一化，但由 MindSpace 注册表映射到稳定 `space_id`） |
| `products/codeleveler/leveler-app/src/memory/mod.rs` | `MemoryRuntime`：配置快照、懒建 AccessPolicy、prompt index 按 session 缓存、句柄/worker slot 管理、worker 优雅取消等待（5s）、`remember` | 进程内 slot + 持久 store | 单测/集成：稳定注入、并发 worker 拒绝、优雅停止、暂停只影响单 session | 单 workspace 进程；`index_cache` 按 session 存完整提示文本；`prompt_index` 仅 rollout Active 暴露；仅 workspace 一个 scope 绑定（global 同 store） | REFACTOR（抽出后端路由/公共 worker 管理）；MindSpace 新增独立 runtime，不复制 worker/lease |
| `products/codeleveler/leveler-app/src/memory/capture.rs` | 触发时机、turn admission 持久化、enqueue、worker drain、follow-up（promotion/GC/auto Dream）、flush 结果分类 | `sessions.db`（turn 准入）+ `memory_state.sqlite` + runtime activity | 集成 28 场景：落盘、重启恢复、取消释放、并行 session、临时工作区、失败不破 turn | 仅在 turn settled 后触发；`freeze_latest_capture_admission` 只认 `finished_at >= process_started` 的 turn，历史不补；抽取调用强制工具、2min timeout、16k output | REUSE 生命周期；REFACTOR 把“后端无关的 Capture worker”参数化，接 MindSpace |
| `products/codeleveler/leveler-app/src/memory/transcript.rs` | 持久消息 → `TranscriptItem`：过滤 System/RuntimeNotice/ProtocolRepair/BackgroundTaskResults/CompactionSummary，丢弃 assistant reasoning，保留文本、tool call、tool result 和图片元数据 | 无 | 单测 | 不包含图片字节，只记录 media_type/byte_len；工具名靠 assistant call id 还原 | REUSE |
| `products/codeleveler/leveler-app/src/memory/dream.rs` | 自动/手动 Dream 策略：默认阈值 20 条或 24h；claim→resume→input→强制工具 `record_memory_plan`→sanitize→commit；3 次计划重试；30min timeout、6h lease；shadow 只校验计划 | 进程 worker slot + engine 状态 | 集成：并发一次、失败保 pending、手动整合、自动旧观察触发、recover | 阈值与 3 分钟空闲/每日/每周需求不同；直接 commit topic，无用户审批；仅 workspace scope；global `/remember` 观察不参与 | EXTRACT（模型调用/重试骨架）；NEW MindSpace Dream 产出 Proposal，使用共享生命周期 |
| `products/codeleveler/leveler-app/src/memory/batch.rs` | Batch Dream 模型循环：catalog 复现、动作解析、plan 校验恢复、repair/truncation 预算、输出限制 | 模型请求 + `BatchDreamStore` | 集成 `batch_dream_settles_each_note_with_typed_edits`；JS 逻辑单测不涉 | 绑定 topic plan；长任务可 30 分钟；客户端需 35 分钟 unknown 观察规则 | REUSE legacy；EXTRACT 通用搜索/读取动作供 MindSpace 后续使用 |
| `products/codeleveler/leveler-app/src/memory/status.rs` / `ui.rs` | 状态投影：scope 文件、计数、lease、activity；预览 bounded read；forget 经 `MaintenanceStore`；路径规范与 UTF-8 前缀处理 | 只读投影 + 管理转命令 | UI 单测/CLI 测试：路径穿越拒绝、截断多字节安全、hash 绑定 | `PREVIEW_BYTES_MAX` 1MiB；只读 legacy store 布局；无 proposal/space/node 概念 | REUSE 投影与转命令模式；NEW MindSpace 状态/提案投影 |
| `products/codeleveler/leveler-app/src/lib.rs` | 组装 `MemoryRuntime`；每 turn 构建 `ToolContext` 时按配置挂 `MemoryAccessResource` 和 `memory_index` | 进程 | 集成验证注入、关闭后不注入 | 只有 legacy memory 注入；无后端路由概念 | REFACTOR 加 provider 路由；NEW MindSpace runtime 挂载 |
| `domains/coding/leveler-agent/src/executor.rs:3328-3350` | 将 `memory_index` 作为 session-prefix advisory prompt segment（来源 `PromptSource::MemoryIndex`），整 turn 字节稳定 | prompt segment | 集成：turn 内稳定、不重复 | 文本由 app 生成；没有动态检索调用 | REUSE 模式；MindSpace brief 同机制但独立来源 |
| `domains/coding/leveler-tools/src/memory_access.rs` + `tool.rs` + `tools/{read,write,edit}.rs` | 普通工具访问 memory 路径前路由 `validate_read`/`record_read`/`preflight_write`/`write`；`owns_path` 跳过 workspace 权限冲突 | 工具层窄接口 | 单测/应用集成 | 模型可直接写 topic（读后写）；无审批/提案；仅 legacy 路径分类 | REFACTOR：MindSpace 的模型写入必须经 Proposal，不允许 file tool 直写受管 Vault |
| `products/codeleveler/leveler-app/src/interactive/review_memory.rs` | Review 专用 `memory_search`：只读 `recall_topic_excerpts`，1..5 topics，query ≤1KiB，结果标“历史上下文非当前事实”；仅在 review engine 注册 | session scope | `manual_review.rs` 2 个 memory 测试 + 工具测试 | 普通 Agent **没有** `memory_search`；只读 manifest 而非 FTS；无结构化 relation/graph | REFACTOR：保留 review 只读/历史上下文语义，后端切换 MindSpace 索引；新增普通 Agent 的 MindSpace 查询工具（由策略控制） |
| `products/codeleveler/leveler-client-protocol/src/{command,event,memory}.rs` | 稳定 wire DTO 与命令/事件：`QueryMemory`、`ReadMemoryFile`、`RememberMemory`、`RunMemoryDream`、`FlushMemory`、`ToggleMemory`、`ForgetMemory`；`MemoryLoaded`/`MemoryFileLoaded`/`MemoryActionFinished` | 客户端协议 | schema/往返测试；`CommandId`/`query_id` 关联；desktop bridge 校验 | 语义按 legacy scope/topic 建模；无 Space/Node/Proposal/Graph；Memory management 未进 HTTP API | REUSE 命令模式与事件关联；NEW `mindspace` 模块 DTO/命令 |
| `products/codeleveler/leveler-tui/src/memory.rs` | `/memory` 模态：双 scope 统一列表、搜索/过滤、预览（Ctrl+F 全屏）、确认 forgetting（4s 双击）、暂停/恢复、命令发送 | 仅展示 + typed commands | 38 个 TUI memory 测试（含窄宽、off、暂停、导航） | 只显示 legacy 文件；无提案审核/差异/关系；无知识空间 | REUSE 界面模式；扩展提案/知识空间视图（新模块或 legacy `/memory` 双模式） |
| `products/codeleveler/leveler-cli/src/memory_cmd.rs` | `leveler memory status/show/remember/forget`，直接构造 `MemoryRuntime` | 调用 app runtime | CLI 测试 4 项 | 无 MindSpace 命令；无后台 daemon 要求（单次进程读配置/状态） | REUSE 模式；NEW `leveler mindspace` 子命令 |
| `products/codeleveler/desktop/src/renderer.mjs` + `memory-action.mjs` + `scripts/r6-memory*.mjs` | Desktop `/memory` 模态 + `/remember` `/dream` `/flush`；35 分钟 action unknown 规则；不直接打开 store | 客户端投影 + tracker | JS tracker 6 测试；dogfood 脚本（R0 未执行真实 dogfood） | 无「知识空间」一级入口；无提案 diff/审核；只支持 legacy 文件 | REUSE tracker/typed-command 模式；NEW「知识空间」页面 |
| `products/codeleveler/leveler-cli/src/desktop_bridge.rs` | 本地桌面桥对 ClientCommand 做形状 allowlist（含 memory 命令）；路径/query_id/长度校验 | 桥接安全边界 | 桥接测试；限制任意命令透传 | 白名单只覆盖 legacy memory 命令；需要加入 MindSpace typed 命令并校验 space_id/proposal_id/hash | REFACTOR |
| `products/codeleveler/leveler-server/src/host.rs:172-174` | Server Mode 启动时调用 `recover_memory_captures` 恢复 capture | 启动钩子 | 复用 app 生命周期 | **HTTP/SSE 管理面未暴露 Memory 管理命令**（`docs/SERVER_MODE.zh-CN.md:175` 明确列出） | 保持不隐式新增；MindSpace 云端/HTTP 能力作为独立设计边界 |

## 3. 逐项回答任务要求确认的 14 项

1. **Capture 触发条件、观察模型、Cursor、租约、失败恢复**
   - 触发：`memory_after_turn` 在顶层 settled turn 后调用（`capture.rs:92`）；仅 `kind in ("user","chat")` 且 `status != "running"`（`capture.rs:82-84`）。turn 准入先持久化到 sessions DB（`freeze_latest_capture_admission`，`capture.rs:218-251`）；进程启动前已完成的 turn 不补记、缺行视为 not eligible（`turn_finished_during_process`，`capture.rs:514-525`；`enqueue_missing`，`capture.rs:261-298`）。
   - 观察模型：`CaptureOutcomeDraft::{Observations(Vec<ObservationDraft>), Noop}`；`ObservationType` 四类（user/feedback/project/reference）；字段 statement(≤1024B)、topic_hint(≤128B)、keywords(≤16×64B)、aliases(≤16×64B)、body(≤8KiB)、extraction_model、prompt_version、created_at（`capture_store.rs:117-197`）；模型输出经 `parse_model_outcome` 清洗/截断/拒绝（`capture_model.rs:89-139`）；文件渲染为 frontmatter v2 + `# statement` + body（`capture_store.rs:1734-1775`）。
   - Cursor：`capture_sessions` 三游标 requested/captured/indexed（`capture_store.rs:1157-1163`）；skipped ranges 推进 requested/captured；终态失败或完成后 `advance_captured_cursor` 只推进连续完成/终态区间（`capture_store.rs:1905-1945`）；索引完成后在 revision fence 下推进 indexed（reconcile `capture_store.rs:942-960`）。
   - 租约：`claim`/`claim_for_session` 5 分钟（app 常量 `capture.rs:57`），owner `<pid>-<uuid>`，attempt+1；`validate_lease` 校验 job_id/owner/expiry/status/attempt/session/range（`capture_store.rs:1799-1825`）；`release_cancelled` 归还 attempt（`capture_store.rs:790-792`）；`fail_terminal` 写 terminal failure 并推进 cursor（`capture_store.rs:751-774`）；app 重试预算 3（`capture.rs:62`）。
   - 失败恢复：文件先 publish create-only，再 outcome 事务；`adopt_complete_orphans` 校验 frontmatter job/session/range/ordinal/count 后采纳完整集合（`capture_store.rs:1306-1514`）；缺失/漂移/quarantine 由 `reconcile` 处理（`capture_store.rs:826-962`、`972-1066`）；`sessions_with_claimable_jobs` 启动恢复（`capture_store.rs:540-565`，app `recover_memory_captures` `capture.rs:153-208`）。

2. **Dream 输入、输出、主题编辑、锁、事务、幂等**
   - 输入：`ConsolidationStore::consolidation_input` 校验 lease，按 claim 列表读取并 hash 核对观察；`read_topics` 读取全部 `topics/*.md`（≤128 文件 / 2MiB / 单 256KiB，`consolidation.rs:1498-1558`）。输出：`TopicOperation::{Create, Update, Delete, Rename, Merge, Split}`，每步必须带 claimed observation 证据（`consolidation.rs:130-175`, `1709-1722`）。模型调用在 app `dream.rs:636-700`，强制工具 `record_memory_plan`，3 次计划重试，30min timeout，16k output，temperature 0。
   - 锁：单一 `consolidation_lock` 行（singleton=1）在 `memory_state.sqlite`，owner/generation/expires_at（`consolidation.rs:303-319`）；`lease_is_active` 同时判断 expiry 与 owner PID 存活（`consolidation.rs:47-67`）；每次变更事务 `validate_lease_tx` 校验 generation（`consolidation.rs:1659-1678`）；`claim` 拒绝活跃租约返回 `Busy`；同时拒绝存在 pending batch plan（`consolidation.rs:320-337`）。
   - 事务/持久化：计划先写 `consolidation_operations.plan_hash` + `consolidation_topic_changes`（含全文）在 IMMEDIATE 事务中（`consolidation.rs:989-1037`），再 `apply_and_archive`（写 topic 文件；通过 `MemoryAccessPolicy` 原子写并持 state DB 事务）→ `topics_written` → 复制归档文件 + `consolidation_archives`/`v2_archive_retention` → `archived` → 删除源文件；`converge_operation` 重建索引项、删除归档路径索引、bump manifest revision 并重生成 `MEMORY.md`；`finish_operation` 置 completed 并释放锁（`consolidation.rs:1146-1338`）。
   - 幂等/恢复：相同 claim 集合生成确定性 operation_id（`consolidation.rs:1805-1815`）；计划 hash 不同拒绝；`commit` 对已完成 operation 返回 `Reconciled`；`resume_planned` 在崩溃后按持久 changes 续跑（`consolidation.rs:1047-1070`）；`reconcile` 完成 `archived` 操作的索引/清单收敛（`consolidation.rs:1105-1144`）；孤儿/不可恢复计划清理与 tombstone 放弃（`consolidation.rs:498-621`）。

3. **Batch Dream 调度、限额、恢复、状态一致性**
   - 手动 `/dream batch`（Desktop/TUI 命令经 app `run_batch_dream`，`batch.rs:279+`）；每次 run 有 `max_run_time`、`max_calls_per_batch`、`max_batch_note_bytes`、`max_request_bytes`（480KiB）；单批最多 20 notes / 256KiB；读取预算 128KiB/run；单次回复最多 12 actions / 32 edits；`MAX_NOTE_DEFERRALS=3` 后归档为 unplaceable；`BatchCommit` 提交前校验 plan、base hashes、dependencies；stage 文件 `.batch-dream-*` + 持久 intent 后发布；恢复 `apply_or_block`/`retry_blocked`/`recover`，阻塞计划不吞并其他 notes（`batch_dream_recovery.rs`）；共享 `consolidation_lock` 与普通 Dream 互斥。

4. **FTS5 真实索引能力、中文检索、召回入口**
   - `schema.rs` 建 `chunks` + contentless `chunks_fts`（FTS5 默认 unicode61）；`index.rs` 的 reindex/delete 维护 FTS；`search_fts` 用 `extract_keywords` 形成 `word OR word`，按 rank 限制。
   - 中文：`extract_keywords` 按非字母数字切分，中文连续文本整体成为一个 token（`query_expansion.rs:157-168`）；FTS5 默认分词把连续中文整段作为一个 token。实测（见 `evidence/fts5-cjk-probe.log`）：`订单结算规则` 是一个 token，`MATCH '订单'` / `MATCH '结算'` 均无结果。因此现有 FTS 不支持中文子串/词级检索。
   - 召回入口：FTS `search_fts` **没有任何生产调用方**（仅测试）。生产只使用 review 的 `recall.rs`（解析 `MEMORY.md` 行，ASCII token + CJK bigram 打分，从 topic 读有界窗口）；普通 Agent 无 `memory_search`，只拿 `MEMORY.md` 索引后用 file tools 读取。

5. **普通 Coding Agent 如何获得记忆**
   - 每 turn 构造 `ToolContext` 时（`leveler-app/src/lib.rs:2651-2661`）：rollout 为 active 时 `prompt_index` 生成含 global/workspace 两个 `MEMORY.md` 的提示（`memory/mod.rs:529-595`），作为 `PromptSegment`（`PromptSource::MemoryIndex`）注入 session-prefix（`executor.rs:3339-3348`），并挂 `MemoryAccessResource` 使 `read/write/edit/list` 等工具路径经 `MemoryAccessPolicy`（`leveler-tools/src/memory_access.rs`，`tool.rs:115/971`）。普通 Agent 没有 `memory_search`/FTS/graph 工具。

6. **Review 专用 `memory_search` 与普通 Agent 差异**
   - `ReviewMemoryTool`（`interactive/review_memory.rs:20-171`）仅注册在 review engine；`memory_search` 在 `OBSERVE_CLASS_TOOLS` 中（`leveler-tools/src/registry.rs:14-33`），非 `MODEL_SURFACE_TOOLS` 通用列表。
   - 行为：输入 query + limit（默认 3，最大 5），query ≤1KiB；只读 `runtime.review_recall` → `recall_topic_excerpts(global, workspace, query, budget)`；默认 3 topics / 1200B excerpt / 6000B total；输出标注历史上下文、不自称当前事实、没命中不证明无规则；路径按 workspace 优先、缺失 scope 为空；结果经 `sanitize_model_visible`；不触发 capture/dream/rollout。
   - 普通 Agent 依赖 prompt 索引 + 通用 `read`；无按需语义查询工具。

7. **`MEMORY.md` 生成与 Token 限制**
   - 由 `scope.rs::render_scope_manifest` 从 `topics/` 与 `observations/_inbox/` 扫描生成；默认预算 8KiB / 64 项 / 描述 ≤512B / include_observations=true；`compact` 预算 8KiB / 512 项 / 无描述 / 无观察 / `slug_tail`（titled 区占 75%，其余 slug 列表 + `N more topics` 计数）；硬上限 `MAX_MANIFEST_BYTES=16KiB`、`MAX_MANIFEST_ENTRIES=512`、`MAX_DESCRIPTION_BYTES=512`（`scope.rs:17-31`, `100-150`, `475-634`）。
   - 每 scope 独立生成；两 scope 注入文本合并进 prompt 约 ≤2×8KiB + 前言；未做 token 计数，使用字节预算估算（约 4 chars/token，见基础说明），没有跨上下文总 token 预算协调器。
   - 写 manifest 使用 `.MEMORY.md.lock` 文件锁 + temp+fsync+persist（`scope.rs:1230-1289`）；每次写路径后 refresh；失败回滚原文件（access_policy）。`set_configured_manifest_budget` 是进程全局 RwLock 单值，多配置实例共享。

8. **Workspace Identity 与 Git Remote 映射**
   - `workspace.rs:5-44`：`for_workspace(cwd, root)` → `MemoryStorage::scoped(root, root/workspaces/<slug>-<hash8>, cwd, ephemeral)`；身份优先 `git -C cwd config --get remote.origin.url`（子进程），`normalize_remote_url` 转 `org/repo`；无 remote 用 canonical cwd。slug 取 repo 名或目录名小写 ASCII 化截 40；hash8 为 blake3(identity) 前 8 hex。
   - 临时目录判定 `is_ephemeral_cwd`：`/tmp`, `/var/tmp`, macOS `/var/folders/.../T/` 及其 canonical 形式；ephemeral 不创建 workspace scope，仅 global + 空目录用于 policy root。
   - 无持久身份注册表；同一 repo 不同 remote 或非 git 移动路径会得到新目录；两 clone 共享 remote 即共享 workspace memory。`for_namespace` 则直接对调用方给出的 namespace 字符串哈希，不解释为路径/Git。

9. **`MemoryStorage::for_namespace` 复用能力**
   - `storage.rs:20-28`：`base = root/namespaces/<blake3(namespace)>`；`scoped(base, base/local, base, false)` → `base/global` 与 `base/local` 两 scope；`ensure_initialized` 创建 legacy 目录结构与 DB。测试 `tests/namespaces.rs` 证明不同 namespace 的 `/remember`、capture job、cursor 相互隔离，`../buyer` 与 `buyer` 哈希不同。
   - 当前无生产消费者（仅 `browse_tests` 与集成测试）；没有 Space 元数据、无 vault 路径、无跨 namespace 引用。适合保留“以稳定身份哈希/ID 寻址而非路径复用”的原则；MindSpace 应使用自己的显式 Space 注册表与布局，不把 Vault 当 legacy scope。

10. **Access Policy、Forget、Tombstone、归档的实际边界**
    - 访问策略：`MemoryAccessPolicy::classify_path` 只识别两个配置根下的 `MEMORY.md`、`topics/<file>.md`、`observations/_inbox/<file>.md`、`archive/**`、nested/protected/outside；含 `..`/绝对路径/符号链接/逃逸拒绝；写入只允许 `.md` direct child of `topics`/`_inbox`；topic ≤256KiB，观察新文件 ≤16KiB 且存在时不可改；写需同进程读过并 snapshot hash 匹配；原子 temp+fsync+rename/persist_noclobber；写期间持 `memory_state.sqlite` IMMEDIATE 锁并 refresh manifest；失败回滚。`read_browsable` 允许用户预览 archive，但 tool path 拒绝 archive 与 excluded。
    - Forget：`MaintenanceStore::forget` 要求相对路径类别合法、64 hex hash、存在 tombstone 或实际 hash 相等（`maintenance.rs:357-467`）；写 `memory_v2_tombstones` + `memory_v2_audit` 后 commit，再 `reconcile_tombstones` 删除文件；tombstone 冲突/quarantine 不删且记 quarantine；活跃 dream/batch lease 时拒绝；`gc` 清理超过保留期的 archive 与 terminal job；tombstone/excluded 文件从 manifest、browse、index、capture/dream 排除。没有版本级删除、没有 Node/Relation/Revision 的级联、没有跨 scope 遗忘。

11. **TUI、Desktop、CLI 现有管理接口**
    - TUI：`/memory` overlay，`leveler-tui/src/memory.rs`（2353 行），键 `↑↓ j k`、`←→ h l` 切换 global/workspace、`Tab`、`/` 过滤、`Enter/Ctrl+F` 预览、`x` 双击 forget、`y` copy path、`t` pause/resume、`r` refresh、`d` dream、`D` batch、`f` flush capture（源码 `memory.rs:746`；`docs/MEMORY.md` 将 `f` 写成 “Refresh the index”，与源码不一致，属文档漂移），`Esc` 返回；命令是 typed `ClientCommand::QueryMemory/ReadMemoryFile/ForgetMemory/RunMemoryDream/ToggleMemory/FlushMemory`。
    - Desktop：`/memory` 模态 + `/remember`/`/dream [batch]`/`/flush`；`renderer.mjs` 仅投影/发送 typed commands；`memory-action.mjs` 35 分钟 unknown 规则；`desktop_bridge.rs` 校验命令形状与路径/hash/长度；`scripts/r6-memory-dogfood.mjs` 真实进程测试脚本（R0 未跑）。
    - CLI：`leveler memory status [--json]`、`show <scope> <path> [--json]`、`remember <text>`、`forget <scope> <path> --hash <blake3>`（`memory_cmd.rs`）；`leveler memory` 不驱动模型 turn；`/memory` `/remember` `/dream` `/flush` 在会话内由 app 处理。
    - Server Mode：仅启动时 `recover_memory_captures`（`server/src/host.rs:172-174`）；文档 `docs/SERVER_MODE.zh-CN.md:175` 明确 Memory 管理等未暴露 HTTP；无独立 memory endpoint。

12. **Server Mode 对 Memory 的支持范围**
    - 运行时仍运行 `leveler-app` 的 MemoryRuntime（自动 Capture/Dream 随会话 turn 发生），启动恢复 capture；但 HTTP/SSE 协议不提供 memory status/browse/forget/dream 等管理面，也没有任意 ClientCommand 透传 Memory 命令（仅 allowlist 适合的服务端命令；详见 `leveler-server` 与文档）。Cloud/多用户接口属于未来契约，不在 R0 实现。

13. **旧存储格式与 Capture/Dream 机制的耦合程度**
    - 高耦合点：
      - `CaptureStore` 硬编码 `scope_dir/{MEMORY.md,index.sqlite,memory_state.sqlite,observations/_inbox,archive}`，观察渲染 v2 frontmatter，使用 legacy `MemoryIndex` 与 manifest。
      - `ConsolidationStore` 硬编码 `topics/*.md` 的 `TopicOperation`、`consolidation_topic_changes` 全文、`archive/<operation_id>/<filename>`、`regenerate_scope_manifest`。
      - `BatchDreamStore` 绑定 topic catalog/plan/path。
      - `MemoryAccessPolicy`/`MaintenanceStore` 路径类别绑定 legacy 目录。
      - `scope.rs` 的 `MEMORY.md`/exclusion SQL 依赖表名 `memory_v2_*`、`capture_observation_files` 等。
    - 可解耦部分：`sqlite_journal`、`chunker`、`capture_transcript`、`capture_eligibility`、`scope` 的通用哈希/渲染/上限逻辑、`capture_store` 的队列/租约/恢复语义、`consolidation` 的 lease/operation/claim/recovery 状态机、`maintenance` 的 tombstone→unlink/排除/quarantine、`access_policy` 的 containment/symlink/atomic 工具。
    - 旧数据格式：观察文件 v2 YAML-ish frontmatter（字符串值 JSON 编码）；state DB schema_version 4（capture_store）与 hardening schema（maintenance）加 `meta.schema_version`；index schema v1；没有表单/关系/版本历史。

14. **旧机制重复实现、隐藏依赖、历史兼容包袱**
    - **重复/死机制**：`dream_lock.rs` 文件互斥与 DB `consolidation_lock` 并存（文件锁无生产调用）；`observation.rs` 遥测类型无生产者（残留 vector/hybrid 概念）；`MemoryIndex::search_fts` 与 `index.sqlite` 索引无生产查询路径（仅测试），实际检索走 `recall.rs` 的 manifest 解析——形成“建了索引但没人查”的隐藏脱节；`MemoryStorage::for_namespace` 仅测试消费。
    - **兼容/隐藏包袱**：`consolidation.rs` 中有 `strip_legacy_provenance`（移除 `<!-- memory-v2 provenance: -->`）；`dream_lock` 兼容 `.dream-lock`；`scope.rs` 处理 schema_version 4 与无 capture 表的 maintenance-only 状态；`type = "v2:"` outcome hash 域；`for_namespace` legacy 布局；`MemoryStorage::new_flat` 供内部构造 index storage（`storage` 字段被 `dead_code` 标注“future scope-aware reads”）。
    - **耦合到产品**：workspace identity 在 app 层用 git 子进程；Memory 积累/注入都在 app 层；`leveler-memory` 本身无内部依赖，是可复用的基础。

## 4. 关键行为与缺陷/限制证据

### 4.1 已确认的正面能力（基线验证）
- 持久队列/租约/崩溃恢复、幂等提交、终态失败与跳过游标有大量确定性测试（`capture_store_tests.rs` 1855 行、`consolidation_tests.rs` 1741 行、`maintenance_tests.rs` 1266 行）。
- 普通工具访问 memory 路径有 containment/symlink/TOCTOU 缓解与回滚；manifest 有界；forget hash 绑定；off rollout 不触碰磁盘（`memory_disabled_integration` 3/3）。
- 自动 Capture/Dream 失败不破坏用户 turn；临时工作区隔离；并发 session 共享 store 不串游标。
- TUI/CLI/Desktop action 投影与命令边界清楚（客户端不直接开 store）。

### 4.2 对 MindSpace 而言必须修的缺口
1. **无知识模型**：仅 topic Markdown + 自由文本，无稳定 Node ID、类型化关系、来源、证据等级、修订历史、Proposal 审批。
2. **无外部编辑保护**：`MemoryAccessPolicy` 的 snapshot 是进程内内存，且校验与 rename 非原子；Obsidian 等外部编辑器可绕过状态锁；没有文件监听/对账、重命名识别、冲突处理。
3. **无版本/撤销**：topic 覆盖写只保留当前文件；只有归档观察文件，没有节点修订。Forget 只有路径级 tombstone，无内容级遗忘与版本清理。
4. **索引与检索脱节**：FTS/index 无生产查询；中文 FTS 实际不可用；Review recall 依赖 manifest 文本正则；普通 Agent 无按需检索/图谱。
5. **布局硬编码**：Capture/Dream/Maintenance/AccessPolicy 深度绑定 `topics/`、`observations/_inbox/` 与 `MEMORY.md`；无法直接服务用户可见 Vault、Space 多空间与附件。
6. **Dream 直接改用户可见内容，无审批**：模型计划直接提交 topics，不区分用户判断/重要决策/合并/删除/敏感共享。
7. **调度粒度不足**：自动 Dream 仅 20 条或 24h；无任务结束/3 分钟空闲/每日/每周调度与进程关闭持久补偿。
8. **多租户/跨 Space 缺失**：只有 global/workspace 两个 scope 目录；`workspace.rs` 身份是路径/remote hash 目录，无 SPACE 注册表、ACL、tenant/principal；`for_namespace` 未生产化。
9. **可观测性遗留**：`observation.rs` 与 `dream_lock.rs` 是死代码；`MemoryIndex.storage` 字段 dead_code。
10. **数据迁移/切换**：现有仅单 rollout 开关，没有“新旧后端唯一路由/回滚”机制；若未来同时挂载会产生双写/重复注入风险（R0 设计要求路由层）。

## 5. 基线执行结果（本仓库 HEAD）

| 命令 | 实际结果 | 证据 |
| --- | --- | --- |
| `cargo test -p leveler-memory` | 256 lib + 1 namespaces PASS，0 failed | `evidence/cargo-test-leveler-memory.log` |
| `cargo test -p leveler-app --test memory_integration` | 28 PASS | `evidence/cargo-test-memory-integration.log` |
| `cargo test -p leveler-app --test memory_disabled_integration` | 3 PASS | `evidence/cargo-test-memory-disabled.log` |
| `cargo test -p leveler-tui --lib memory` | 38 PASS（过滤后） | `evidence/cargo-test-tui-memory.log` |
| `cargo test -p leveler-cli --test memory_commands` | 4 PASS | `evidence/cargo-test-cli-memory.log` |
| `cargo test -p leveler-app --lib memory` | 24 PASS（filtered 758 out） | `evidence/cargo-test-app-lib-memory.log` |
| `cargo test -p leveler-app --test manual_review memory` | 2 PASS（filtered 48 out） | `evidence/cargo-test-manual-review-memory.log` |
| `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | 6 PASS | `evidence/desktop-memory-action-test.log` |
| `./dev arch` | PASS：49 packages，62 rules，0 ratchet entries | `evidence/dev-arch.log` |

未在本轮执行（明确 `NOT_TESTED`）：真实 Provider 端到端召回（不构造/不读取真实用户数据）、Desktop 真实 dogfood 脚本、Windows/Linux 跨平台运行、全 workspace 测试/全量 clippy/release gate。本机 `~/.leveler/memory/` 未被读取或修改。
