# Storage Consistency Evidence (R1)

## 1. 真源分离与安全约束

- Vault：`~/Documents/MindSpace`（可配置，可迁移，存 Markdown/未来附件）。
- State：`~/.leveler/mindspace/{state.sqlite,index.sqlite,revisions/objects,conflicts}`（可配置）。
- `MindSpaceConfig::validate`：拒绝相对路径、State 位于 Vault 内部/Vault 位于 State 内部、State 位于已知同步目录（iCloud/Dropbox/OneDrive/Google Drive 等）。
- 默认 `enabled = false`；`status` 与默认启动不创建 Vault/state/index；只有显式 `leveler mindspace init` 创建布局与状态。

## 2. 原子交换与竞争（R1-05）

实现：`capabilities/leveler-mindspace/src/exchange.rs`

协议：
1. 读取 base bytes/hash（调用方保存 `base_hash`、`base_revision_id`）。
2. 候选 blobs 先写入内容寻址对象；在目标目录写入并 `fsync` 临时候选文件（`prepare_candidate`）。
3. 持久化 `commit_intents`（`prepared`，含 base/new hash、candidate blob、temp path、lease generation、payload）。
4. 原子交换：macOS/Linux 使用 `rustix::fs::renameat_with(..., RenameFlags::EXCHANGE)`（macOS = `RENAME_SWAP`，Linux = `RENAME_EXCHANGE`）；无原语平台使用保守 fallback（`target→backup`、`candidate→target`、`backup→temp`，失败尝试恢复）。
5. 交换后读取被换出的旧文件（位于 temp）计算 `displaced_hash`：
   - `== base_hash`：确认目标文件 hash == new_hash，删除 temp，`fsync` 父目录 → 成功；
   - `!= base_hash`：立即换回，用户字节回到目标；候选 blob 保留在 objects/conflicts 诊断；调用方 Proposal → `conflicted`，不产生成功 Revision。
6. 状态最终化：Node / Relation / Revision / Proposal / Intent 在同一 `IMMEDIATE` 事务提交，事务内重新校验 scope lease generation；事务后更新 index（失败只标记 `index_health.dirty` 并记录 audit，不冒充提交失败或成功）。

证据：
- `exchange::tests::applies_when_base_matches`
- `exchange::tests::precheck_mismatch_does_not_touch_target`
- `exchange::tests::post_exchange_displacement_restores_user_bytes`（在 precheck 与 exchange 之间确定性写入外部字节 → 交换后回滚；最终目标文件 = 外部字节）
- `exchange::tests::new_file_does_not_overwrite_existing`
- `exchange::tests::candidate_corruption_is_detected_before_exchange`
- `exchange::concurrency_tests::concurrent_writers_with_same_base_have_single_winner`（8 线程真实竞争；连续 5 次通过；恰有一个 Applied，其他 Conflict，最终字节 = winner）
- `proposal_commit::stale_base_and_external_change_conflict_without_touching_user_bytes`（approval 后外部修改 → 提交 conflicted，用户字节保留，无新 Revision）
- `proposal_commit::transient_write_failure_keeps_proposal_approved_and_retry_succeeds`（只读目录触发 prepare 失败 → Approved + last_error，恢复后可重试成功）

## 3. Intent 崩溃恢复（R1-06）

`reconcile` 启动时先调用 `recover_intents`（在持有 scope commit lease 下）：

| 磁盘实际 hash | 行为 | 证据 |
| --- | --- | --- |
| == `new_hash` | roll-forward：补写 Node/Relation/Revision/Proposal applied/Intent published | `proposal::crash_recovery_tests::exchanged_intent_rolls_forward_on_recovery` |
| == `base_hash`（或 base=None 且文件不存在） | abort：清理临时文件，Intent aborted，Proposal 保持 approved 可重试 | `prepared_intent_before_exchange_aborts_and_retry_succeeds`（随后重试提交成功） |
| 其它 hash / 文件消失（原存在） | 外部内容优先：不覆盖，候选进 `conflicts/` 记录+副本，Proposal→`conflicted`，Intent conflicted | `external_content_during_intent_becomes_conflicted_without_overwrite` |
| `RollbackFailed` | Intent phase `critical`，不自动重放，health 报 critical；临时/用户字节路径保留 | 代码路径 + health 字段（未人为制造 OS 交换回滚失败） |

## 4. Reconcile 行为（R1-01/02/03/07/08/09/10/12/14）

- 扫描范围：Vault 根递归，忽略点目录/配置忽略项（`.obsidian`、`.git`、`.trash`、`.mindspace` 等），不跟随 symlink，只处理普通文件；限制目录项 100k / 文件 10k，超限显式 `truncated` 与 `scan_limit` issue，不静默截断；超 256KiB Markdown 记 issue 不覆盖。
- 解析失败（非法 YAML/非 UTF-8/未知高版本 `mkp_version`）：原文件逐字节不动，记录 parse_error/unsupported_version，不进入关系/索引。
- 采纳：无 frontmatter 文件分配 `nd_`，通过 CAS 在文件头插入最小 MKP frontmatter；已有 frontmatter 但缺 MKP 字段时只在开头插入缺失行，**既有 frontmatter 行与正文逐字节保留**（含 CRLF、未知字段）。
- 外部编辑：hash 变化生成 `external_edit` Revision（parent=当前 revision），旧/新 blob 均可得，更新 Node/关系/来源/索引。
- 移动/重命名：优先按 frontmatter `mkp_node` 保留身份；无 ID 时同名 hash 唯一匹配移动、多义不猜；路径历史审计；删除文件标记 external deleted 保留 Revision。
- 重复 `mkp_node`：记录 `identity_conflicts`，不自动合并/改写任一文件；健康报告可见；手动修复后冲突消失。
- 关系/Wikilink：`mkp_relations` 为 typed relation 真源，Wikilink 仅从正文派生，不生成 typed relation；断链/悬空关系健康报告，不自动改正文。
- 证据：`vault_consistency.rs` 12 项集成测试、CLI e2e、100 文件/1000 节点测试。

## 5. 删除/归档/遗忘语义区分

- 普通外部删除：Reconcile 标记 Node `deleted`，保留 Revision/blob，不进 active 搜索/图。
- 归档：Node `archived` 默认不进入搜索生命周期（可用 `--include-archived` / status 过滤显式查询），不删除。
- 明确 Forget：见 `proposal-forget-evidence.md`（tombstone + 清理 + suppression + quarantine）。

## 6. 真实 Obsidian 与跨平台未验证

- **NOT_TESTED**：真实 Obsidian GUI（macOS）未启动；为避免触碰用户真实 Obsidian 配置/vault，未执行 GUI 自动化。已完成相同文件语义的集成/故障注入测试。
- **手动验收步骤（待执行）**：
  1. 在临时 HOME 与临时 Vault 执行 `leveler mindspace init`；
  2. 用 Obsidian 打开该 Vault，创建/编辑/保存中文与英文 Markdown（含未知 YAML 字段与 Wikilink）；
  3. 执行 `leveler mindspace reconcile` 与 `search`/`nodes show`，确认 Node ID 稳定、正文与未知字段保留、Revision 增加；
  4. 在 Obsidian 中重命名/移动文件，确认 Node ID/Revision 不变、path 更新、Wikilink 解析与断链报告正确；
  5. 在 Obsidian 保存同时执行 `leveler mindspace` 提交（需 R2+ 入口），确认冲突不覆盖用户字节；
  6. 检查 `.obsidian/` 未被索引或改写。
- **NOT_TESTED**：Windows `ReplaceFileW`/fallback、Linux `RENAME_EXCHANGE`、其他文件系统（网络盘/外置特殊 FS）上的交换语义；本机仅在 macOS APFS 上验证。
