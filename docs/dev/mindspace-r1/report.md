# MindSpace R1 · Knowledge Foundation & Safe Vault

## 1. 最终结论

```text
MINDSPACE_FOUNDATION = PASS
MKP_V1_IMPLEMENTATION = PASS
VAULT_CONSISTENCY = PASS (macOS 实测；Windows/Linux NOT_TESTED)
OBSIDIAN_COMPATIBILITY = NOT_TESTED
CJK_SEARCH = PASS
PROPOSAL_COMMIT_SAFETY = PASS
FORGET_SAFETY = PASS
LEGACY_MEMORY_REGRESSION = PASS
ARCHITECTURE_GATE = PASS
R2_READINESS = READY
OVERALL_R1 = CLOSED
```

- 范围：R1 知识底座（MKP V1 对象/身份、Vault 对账与双向维护、Revision/Proposal/Commit Authority、Forget、CJK 检索、显式 CLI 诊断）。未实现自动 Capture/Dream 接入、自动模型 Proposal、Desktop 知识空间 UI、附件解析、云端同步或旧记忆迁移（这些属于 R2–R5）。
- 真实 Obsidian GUI 未在本轮执行验收：为避免修改用户真实 Obsidian 配置/库，未启动真实 Obsidian；以相同的保存/重命名/移动/删除文件语义做集成与竞争测试。`OBSIDIAN_COMPATIBILITY = NOT_TESTED`，手动验收步骤见 `storage-consistency-evidence.md`。
- Windows/Linux 未做真机验收；交换协议在 macOS 用 `rustix::fs::renameat_with`（`RENAME_SWAP`）实测，其他平台有保守 fallback 实现但未验证，未宣称跨平台完整通过。
- 最终候选实现 Commit：`08b6cf893d51cc35aac2ee07b5e552c1bcc67b5e`，Tree：`15ffeb9f66438e8c5533d60d02d9fd39cfd8c193`；R1.1 共享原语抽取 Commit：`28d881e508aac9ff013f431a2a4cbdba38060b7d`；共享后续修复 Commit：`1808174b3da841bcc1884c7fbb236e32af3450c4`；基线 `f99c5fed4f5307ef98ccebc55d7581cf902ec6e4`。本目录的文档/证据提交只新增 `docs/dev/mindspace-r1/`，不改变编译源码。
- 本机已安装 `/opt/homebrew/bin/leveler` 未替换（仍为 `1.0.30 (c78171b74cdb)`）；未 Push/Tag/Release。

## 2. 交付与验证汇总

### 2.1 新能力

| 能力 | 实现位置 | 主要证据 |
| --- | --- | --- |
| MKP V1 ID、对象模型、枚举与字段校验 | `capabilities/leveler-mindspace/src/{ids,model}.rs` | 41 项 crate 单元测试；`final-mindspace-tests.log` |
| Obsidian 兼容 Markdown/frontmatter/Wikilink | `src/markdown.rs` | 未知字段/CRLF 保留、坏 YAML/未知版本拒绝、正文逐字节保持 |
| Vault 布局、扫描上限、路径 containment/符号链接拒绝 | `src/vault.rs` + `leveler-memory::path_safety` | R1-12；`vault_consistency.rs` |
| State SQLite / schema version / leases / intents / tombstones / audit | `src/state.rs` | 租约 fencing、生成单调、并发审批测试 |
| 原子 CAS 交换与冲突回滚、交换后字节核对 | `src/exchange.rs` | 确定性冲突注入 + 8 线程真实竞争（5 次重复通过）；R1-05 |
| 可携带内容寻址 Revision blob | `src/blob_store.rs` | 去重/损坏检测/共享引用保留 |
| Reconcile、采纳、外部编辑、移动/重命名、重复 ID、删除 | `src/reconcile.rs` | 100 文件批量；R1-01..R1-14 |
| Proposal 状态机 + KnowledgeCommitAuthority + 恢复 | `src/proposal.rs` | 8 项集成测试 + 3 项崩溃恢复测试；R1-06/17/18 |
| Forget / Tombstone / 隐私清理 / quarantine / suppression | `src/forget.rs` | 6 项 forget 集成测试；R1-13 |
| 可重建索引、CJK 分词、图谱投影 | `src/index.rs` + `leveler-memory::query_expansion` | 4 项搜索/隔离/重建测试；1000 节点性能基准 |
| CLI 显式诊断入口 | `products/codeleveler/leveler-cli/src/mindspace_cmd.rs` | 3 项真实二进制进程测试；R1-20 关闭不创建 |
| 架构边界与文档 | `.leveler/architecture-boundaries.json`、`docs/ARCHITECTURE*.md` | `./dev arch`：50 packages / 64 rules / 0 ratchet |

### 2.2 真实执行结果（全部来自当前候选，详见 `evidence/`）

| 门禁 | 命令 | 结果 | 日志 |
| --- | --- | --- | --- |
| MindSpace 全测试 | `cargo test -p leveler-mindspace` | PASS：73 项（41 单元 + 6 forget + 1 性能 + 9 proposal + 4 search + 12 vault） | `evidence/final-mindspace-tests.log` |
| MindSpace 编译检查 | `cargo check -p leveler-mindspace` | PASS | `evidence/final-mindspace-check.log` |
| MindSpace/Memory/CLI clippy | `cargo clippy -p <crate> --all-targets -- -D warnings` | PASS（三 crate） | `evidence/final-clippy-*.log` |
| CLI `mindspace` 进程测试 | `cargo test -p leveler-cli --test mindspace_commands` | PASS：3/3 | `evidence/final-cli-mindspace-commands.log` |
| 1000 节点基准 | `cargo test -p leveler-mindspace --test performance -- --nocapture` | PASS：reconcile 17.89s，search 0.82ms，rebuild 190ms，二次未变更 reconcile 111ms | `evidence/final-mindspace-performance.log` |
| Legacy memory 库 | `cargo test -p leveler-memory` | PASS：249（248 lib + 1 namespace；0 failed） | `evidence/final-leveler-memory.log` |
| Legacy app 集成 | `cargo test -p leveler-app --test memory_integration` | PASS：28/28 | `evidence/final-memory-integration.log` |
| Legacy disabled 隔离 | `cargo test -p leveler-app --test memory_disabled_integration` | PASS：3/3 | `evidence/final-memory-disabled.log` |
| Legacy app lib memory | `cargo test -p leveler-app --lib memory` | PASS：24 | `evidence/final-app-lib-memory.log` |
| Legacy TUI memory | `cargo test -p leveler-tui --lib memory` | PASS：38 | `evidence/final-tui-lib-memory.log` |
| Legacy CLI memory | `cargo test -p leveler-cli --test memory_commands` | PASS：4/4 | `evidence/final-cli-memory-commands.log` |
| Legacy manual_review | `cargo test -p leveler-app --test manual_review memory` | PASS：2 | `evidence/final-manual-review-memory.log` |
| Desktop action tracker | `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | PASS：6/6 | `evidence/final-desktop-memory-action.log` |
| 架构门禁 | `./dev arch` | PASS：50 packages / 64 rules / 0 ratchet | `evidence/final-dev-arch.log` |

说明：Legacy memory 测试数从基线 257（256 lib + 1 namespace）变为 249，原因是 R0 台账要求 retire 的 `dream_lock.rs`（24 项无生产调用测试）与无生产者的 `observation.rs` 类型被删除，同时新增 16 项共享原语测试（4 coordination + 4 path_safety + 5 CJK 分词/查询 + 2 tokenized FTS + 1 schema version）；Legacy 行为断言全部通过。

## 3. 验收矩阵 R1-01 至 R1-20

| ID | 结果 | 证据/测试 |
| --- | --- | --- |
| R1-01 无 frontmatter 采纳 | PASS | `vault_consistency::adopts_plain_markdown_and_preserves_body_bytes`；CLI e2e reconcile adopted |
| R1-02 非法 YAML / 非 UTF-8 / 高版本 | PASS | `parse_errors_and_unsupported_versions_stay_untouched` |
| R1-03 未知 YAML 字段往返保留 | PASS | `preserves_unknown_frontmatter_fields_and_crlf_body`、markdown 单测 |
| R1-04 Obsidian 风格外部编辑 | PASS | `preserves_unknown_frontmatter_fields_and_crlf_body`（新/旧 blob、parent、index）、`external_rename_and_move_preserve_stable_identity` |
| R1-05 外部保存与内部提交竞争 | PASS | `exchange::tests::post_exchange_displacement_restores_user_bytes`（先 base 读取后外部写，交换后核对换回）；`concurrent_writers_with_same_base_have_single_winner`（真实 8 线程，重复 5 次）；proposal stale base 冲突测试 |
| R1-06 提交崩溃恢复 | PASS | `proposal::crash_recovery_tests::{prepared_intent_before_exchange_aborts_and_retry_succeeds,exchanged_intent_rolls_forward_on_recovery,external_content_during_intent_becomes_conflicted_without_overwrite}` |
| R1-07 Vault 迁移 | PASS | `vault_relocation_preserves_identity_and_revisions` |
| R1-08 重复 node_id | PASS | `duplicate_node_id_is_reported_without_rewriting_or_merging`（冲突报告、不修改、不合并、解决后正常） |
| R1-09 断链/悬空关系/缺失附件 | PASS | `broken_wikilinks_and_dangling_relations_are_reported_untouched` |
| R1-10 外部重命名/移动 | PASS | `external_rename_and_move_preserve_stable_identity`（带 ID）、`unique_content_match_moves_node_without_mkp_node`（唯一内容匹配） |
| R1-11 索引重建 | PASS | `index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds`、CLI e2e（删除 index 后 search 失败、rebuild 恢复） |
| R1-12 路径穿越/符号链接逃逸 | PASS | `path_escape_and_symlink_files_are_rejected_or_ignored`、markdown/vault/exchange/path_safety 单测 |
| R1-13 Forget | PASS | `forget_safety` 6 项（hash 不匹配拒绝、tombstone 先写、文件删除、索引/搜索排除、隐私清 blob、重建不复活、幂等、崩溃恢复、共享 blob 保留、quarantine、source/revision 语义） |
| R1-14 100 文件增删改移 | PASS | `bulk_100_files_add_modify_move_delete`（100 初始 + 10 改/10 移/10 删/10 增；计数、ID、搜索一致） |
| R1-15 1,000 节点性能 | PASS | `performance::thousand_nodes_reconcile_search_and_rebuild_are_bounded`（1k 节点；10k 属 R5，未测） |
| R1-16 多 Space 隔离 | PASS | `search_and_index::spaces_are_query_and_relation_isolated_in_shared_state` |
| R1-17 Proposal 状态机/幂等/旧 hash | PASS | `proposal_commit` 8 项（approval/applied 分离、重复 approve/commit、非法转换、content_hash 校验、并发审批单事件） |
| R1-18 rejection suppression | PASS | `rejected_proposal_suppresses_same_evidence_until_new_evidence_or_override` |
| R1-19 架构隔离 | PASS | `./dev arch` + `runtime-domain-no-mindspace` 规则与 `leveler-mindspace` 允许列表仅 `leveler-memory` |
| R1-20 Legacy 回归 + disabled 不创建 | PASS | 上述 Legacy 命令全绿；`mindspace_commands::status_is_disabled_by_default_and_creates_nothing` 验证默认状态不创建 Vault/state |

## 4. 最终必须回答的问题

**Q1：MindSpace 是否拥有独立、可靠的知识真源、稳定身份、关系和检索能力？**
是。`capabilities/leveler-mindspace` 独立于 Runtime/Coding Domain，`state.sqlite` + 内容寻址 blobs 为身份/版本/审批/遗忘真源，Vault Markdown 为可携带知识正文，`index.sqlite` 可完全重建；Node ID 为 CSPRNG ULID 风格且跨移动稳定；typed relations 与 Wikilink 分离。证据见 `architecture-validation.md`、`implementation-ledger.md` 与测试日志。

**Q2：用户通过 Obsidian 修改文件时，MindSpace 能否正确识别变化并保护人工内容？**
在文件/协议层可以：Reconcile 识别新增、编辑、重命名、移动、删除，外部编辑生成 append-only Revision，未知 YAML 字段与正文保留，CAS exchange + 交换后字节核对在冲突时换回用户字节且 Proposal 标 `conflicted`。**真实 Obsidian GUI 行为未验收（NOT_TESTED）**，见 `storage-consistency-evidence.md` 的手动验收步骤与剩余风险。

**Q3：中文 FTS5 是否真正通过生产查询接口工作，而不只是索引单元测试通过？**
是。索引写入与查询共用 `leveler_memory::query_expansion` 的 CJK 分词（ASCII 词 + CJK unigram/bigram），`leveler memory` 旧 API 保持原行为；`leveler mindspace search` 真实二进制与 `MindSpaceService::search` 均已验证连续中文、中英混合、标题/路径检索、跨目录移动后检索、索引损坏显式 `IndexNotReady` 与重建。见 `search-evaluation.md`。

**Q4：Proposal、Revision、Forget 是否满足并发、故障恢复与隐私安全要求？**
在 R1 单节点/单目标提交范围内是：审批与提交分离、content_hash 绑定、幂等、拒绝抑制、lease generation fencing、intent 三分支恢复（roll-forward/abort/conflict）、tombstone 先于文件删除与隐私 blob 清理、quarantine 保留不匹配文件、suppression 阻止复活。Merge/Split/UpdateRelation 多目标变更在 R1 明确返回 `Unsupported`（未假装支持）；Windows/Linux 与真实 Obsidian 未测。见 `proposal-forget-evidence.md`。

**Q5：现有 Memory Engine 是否保持全部既有行为和回归测试？**
是。全部 R0 Legacy 命令重新执行通过；仅移除 R0 要求 retire 的无生产调用 `dream_lock` 文件锁（保留并迁移 `is_process_alive` 到 `coordination`）与无生产者 `observation` 遥测类型；`leveler-memory` 仍零内部依赖，`./dev arch` PASS。测试数变化原因见 `legacy-regression.md`。

**Q6：R2 是否可以直接复用现有 Capture/Dream 生命周期，并将其输出转换为受控 Proposal，而不重复实现状态机？**
可以（接口/设计层面，未在 R1 实施 Capture/Dream 参数化）。R1 已提供可复用的 `coordination`（租约/存活）、`path_safety`（containment/原子写）、CJK tokenizer/FTS helpers、schema 版本检查，以及 MindSpace 侧 `Observation`/`Source`/`Proposal`/`KnowledgeCommitAuthority` 表和 API。R2 需要把 `CaptureStore`/`ConsolidationStore` 参数化为 `(state_db, scope_key, layout)` 并把 Dream 产物改为 Proposal（不复制状态机），契约见 `r2-interface-readiness.md`。

## 5. 未验证与剩余风险

- **真实 Obsidian GUI**：NOT_TESTED（创建保存、重命名、移动、插件改 frontmatter、原子保存窗口）。R1 不宣称完整 Obsidian 兼容性已验证。
- **Windows / Linux**：NOT_TESTED；Linux 交换基于 `renameat2(RENAME_EXCHANGE)` 预期可用但未在本机验证，Windows 使用保守 fallback 未验证。
- **多目标 Proposal**：merge/split/update_relation/多文件变更在 R1 未实现，明确返回 `Unsupported`。
- **AccessPolicy**：本地 V1 默认单 owner principal（`usr_local`）+ Space 过滤；多主体 ACL 强制路径留给 R2+ 产品路由与云端。
- **1k 性能**：debug 构建 1000 节点首次采纳 17.9s（每文件 fsync 原子写）；10k 节点与 release 基准属 R5/R4。
- **Legacy 旧记忆**：未读取、未修改、未迁移；R1 不切换旧 `/memory` 行为。
