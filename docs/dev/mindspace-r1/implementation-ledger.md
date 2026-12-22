# R1 Implementation Ledger

## 1. 范围与提交

- 基线：`f99c5fed4f5307ef98ccebc55d7581cf902ec6e4`（`main`，R0 CLOSED），结论见 `docs/dev/mindspace-r0/report.md`。
- 专项分支：`mindspace-r1`；Worktree：`/Users/mengmian/Develop/app/CodeLeveler-mindspace-r1`。
- 分阶段提交（均为本地提交，未 Push/Tag/Release）：
  1. `28d881e5` — R1.0 基线证据 + R1.1 共享原语抽取（`coordination`、`path_safety`、CJK tokenizer/FTS helpers、schema version、retire `dream_lock`/`observation`）。
  2. `1808174b` — 共享原语后续（`sync_parent_dir`、clippy 清理）。
  3. `08b6cf89` — R1.2–R1.6：`capabilities/leveler-mindspace`、Vault/Reconcile/Exchange/Proposal/Forget/Index、CLI `leveler mindspace`、边界注册与文档。
  4. 本 `docs/dev/mindspace-r1/` 文档与证据提交（仅文档/日志，不改编译源码）。

## 2. R1.1 Legacy 原语台账变更

| 项 | 处理 | 位置 |
| --- | --- | --- |
| `dream_lock.rs` | RETIRE（无生产调用）；`is_process_alive` 迁移至共享模块 | `leveler-memory::coordination::is_process_alive` |
| `observation.rs` | RETIRE（无生产者/消费者） | 已删除 |
| `consolidation.rs` lease helpers | 委托 `coordination::{owner_is_alive, lease_is_active}` | `consolidation.rs` |
| `access_policy.rs` 路径/原子写 | 抽取并共用 `path_safety::{resolve_nearest_existing, reject_symlink_components, persist_atomically}` | `capabilities/leveler-memory/src/path_safety.rs` |
| 路径安全/有界读/原子写 | 新增 `path_safety`（`^-` 拒绝、no-follow 有界读、temp+fsync+原子发布、目录 sync） | `path_safety.rs` |
| CJK 分词/查询 | 新增 `tokenize_search_text` / `tokenize_query` / `build_fts_match_query`；旧 `extract_keywords` 保持原行为 | `query_expansion.rs` |
| Index schema version | `meta.schema_version` 校验；未知/更新版本显式要求 rebuild；共享 `fts_insert_text`/`fts_delete_text`/`fts_match` | `schema.rs`, `index.rs` |
| `CaptureStore`/`ConsolidationStore` 参数化 | **不在 R1 修改行为**（按 R0 阶段划分保留 R2）；仅提供可复用原语与接口草案 | `r2-interface-readiness.md` |

未修改 `runtime/*`、`domains/coding/*`、旧 `[memory]` 配置默认值、`~/.leveler/memory/` 数据或旧 `/memory` 语义。

## 3. 新 Crate `capabilities/leveler-mindspace`

| 模块 | 职责 |
| --- | --- |
| `ids.rs` | `sp_/nd_/rel_/src_/rev_/obs_/prop_/op_/pol_/att_` + 26 位 Crockford Base32 ULID（时间 48bit + OS CSPRNG 80bit）；严格格式校验 |
| `model.rs` | MKP V1 `Space/Node/Relation/Source/Revision/Observation/Proposal/AccessPolicy` 及枚举/校验、路径规则 |
| `markdown.rs` | frontmatter 解析/保留未知字段/无损插入、H1/标题、Wikilink 解析、PATCH JSON↔YAML 转换 |
| `secret.rs` | Vault/Proposal 写入前高置信密钥形态检测（fail closed） |
| `config.rs` | `MindSpaceConfig`（默认 `enabled=false`、默认路径、限额、独立路径校验与同步目录拒绝） |
| `state.rs` | `state.sqlite` schema v1：spaces/nodes/relations/sources/revisions/observations/proposals/events/audit/suppressions/tombstones/quarantine/intents/scope_locks/issues/conflicts/path_history/pending_adoptions/index_health |
| `vault.rs` | Vault 布局、显式 init（默认目录 + 首页）、有界扫描（目录/文件上限、忽略点目录/配置目录、不跟随 symlink）、安全路径解析、外部删除探测 |
| `exchange.rs` | 临时候选 fsync + 原子交换（macOS/Linux `renameat_with`，其他平台保守 fallback）+ 交换后 displaced hash 核对/换回/回滚失败 critical |
| `blob_store.rs` | `revisions/objects/<xx>/<hash>` 内容寻址、去重、哈希校验、损坏检测、删除 |
| `reconcile.rs` | 先恢复 intent/tombstone，再扫描分类：解析失败不动文件、外部编辑 Revision、移动/重命名保留 ID、重复 ID 冲突、唯一内容匹配、新笔记 CAS 采纳、外部删除、相关性/来源投影、索引同步 |
| `index.rs` | `index.sqlite`（chunks/FTS5/CJK 预分词、nodes_index、relations_index、wikilinks、sources_index、index_state）；可重建；显式 NotReady；图谱（typed 与 wikilink 分开）；生命周期/空间过滤 |
| `proposal.rs` | Proposal 创建/归一化 hash/suppression、状态机转换/幂等/并发、Commit Authority（precheck→blob→intent→exchange→finalize）、冲突证据、崩溃恢复 |
| `forget.rs` | Node/Source/Revision 遗忘：hash 绑定→先写 tombstone/fingerprint→文件删除或 quarantine→revision/blob 清理（共享引用保留）→索引清理→崩溃恢复；重复幂等 |
| `health.rs` | 缺文件/hash 不一致/缺失或损坏 blob/解析错误/身份冲突/断链/悬空关系/pending adoption/intent/tombstone/quarantine/index 状态 |
| `service.rs` | 组合根门面：`init_space`、只读 `status`、`open_existing`、reconcile、rebuild_index、nodes、search、graph、health、forget、commit_proposal；Vault 路径迁移安全校验 |
| `products/codeleveler/leveler-cli/src/mindspace_cmd.rs` | `leveler mindspace init/status/reconcile/rebuild-index/nodes list|show/graph/search/health/forget`；调用同一 Service，不复制逻辑；不启动 Runtime/模型 |

## 4. 已知 R1 边界（如实记录）

- `merge_nodes`/`split_node`/`update_relation`/`forget_node` Proposal kind 与多目标实例在同一 R1 提交中明确返回 `Unsupported`（单节点创建/更新/关系增删/状态与元数据修改可用）。
- R1 未接入自动 Capture/Dream/模型提案（R2）；`Observation` 表与 API 已就绪但无自动生产者。
- R1 未提供附件 PDF/DOCX 解析（R4）；`Source.artifact_ref` 字段与基础 Source 存储已实现。
- R1 未新增 Server Mode HTTP 管理接口，未接入 TUI/Desktop（R3）。
- `AccessPolicy` 数据模型与本地 owner default 已实现/持久化；R1 API 以本地 owner principal 运行，未提供多用户认证面。
