# Proposal / Revision / Forget Evidence (R1)

## 1. Proposal 状态机与 Commit Authority

实现：`capabilities/leveler-mindspace/src/proposal.rs`、`state.rs`

- 状态：`pending / approved / applied / rejected / deferred / superseded / conflicted`；`applied` 仅在 Commit Authority 完成 Vault 交换 + Revision/Node/Relation/Proposal 状态事务后写入。
- 创建：校验 kind/change 组合、base_targets、证据 Observation/Source 存在且未遗忘、至少一个证据；规范化 `content_hash` 绑定 kind+base_targets+changes+evidence+source_ids+supersedes；`suppression_key` 归一化 space+kind+targets+changes（忽略生成的 node/relation ID）。
- 风险：`low_auto` 创建即 `approved`（decision actor=`policy`，action=`auto_approve`，绑定 hash）；`requires_approval` 创建为 `pending`。
- 决策：
  - `approve`：仅 pending；decision 绑定 content_hash；重复 approve / applied 后重复 approve 返回既有 decision，不产生第二次事件/提交。
  - `reject`：pending/deferred → rejected；写入 `rejected_suppressions(space, suppression_key, evidence_fingerprint)`；重复 reject 幂等。
  - `defer`：pending → deferred；`resume`：deferred → pending（保留 event，decision 清空等待重新决定）。
  - 非法转换（如 rejected 后 approve、pending 直接 commit、superseded/conflicted 再决定）显式失败。
- Commit Authority（唯一写入路径）：
  1. 获取/校验 `scope_locks` commit lease（owner + 单调 generation + expiry + 进程存活，复用 `leveler-memory::coordination`）；
  2. 预检 base targets（node_id/path/base_revision/base_content_hash/change base_revision），读取磁盘实际字节并校验 `node.content_hash`；任一不匹配 → Proposal `conflicted`，不写文件；
  3. 构建候选（保留未知 frontmatter/正文；拒绝 secret；限制 max bytes；校验 UTF-8/frontmatter/MKP 元数据）；
  4. 写候选 blob（内容寻址）→ 在目标目录写并 fsync 临时文件 → 持久化 intent（`prepared`）→ 原子交换 → post-check；
  5. 冲突：换回用户字节，Proposal `conflicted`，证据写 `conflicts/<intent>.json` 与 candidate 副本，无成功 Revision；
  6. 成功：同一 IMMEDIATE 事务内要求 lease 仍有效，写 Node/Relation/Revision、Proposal `applied`（commit json revision_ids/attempt/lease/intent）、Intent `published`、audit；随后同步索引（失败标记 `index_health.dirty` + audit，不阻断提交结果）；
  7. 可重试写入失败：Proposal 保持 `approved`、attempt++、last_error 记录、audit；恢复后可重试；
  8. 崩溃恢复（见 `storage-consistency-evidence.md`）：roll-forward / abort / conflicted / critical 不自动重放未知写。

### 证据

- `proposal_commit`（9 项集成测试）：
  - `approval_and_application_are_separate_and_commit_is_idempotent`
  - `low_auto_policy_approves_at_creation_and_commits`
  - `stale_base_and_external_change_conflict_without_touching_user_bytes`
  - `invalid_transitions_are_rejected`
  - `rejected_proposal_suppresses_same_evidence_until_new_evidence_or_override`（R1-18）
  - `create_node_and_relation_proposals_commit_through_authority`（创建节点、AddRelation、DeleteRelation）
  - `secret_content_is_rejected_before_any_write`
  - `concurrent_approvals_fence_a_single_decision`（2 线程并发 approve → 单 decision/single event）
  - `transient_write_failure_keeps_proposal_approved_and_retry_succeeds`
- `proposal::crash_recovery_tests`（3 项，见 R1-06）
- 状态机幂等/旧 content_hash/审批与提交并发和 stale base 均实测通过。

## 2. Forget 安全语义

实现：`capabilities/leveler-mindspace/src/forget.rs`

顺序（Node 示例）：
1. 校验权限/上下文（scope lease）与目标绑定：必须提供匹配的 64 位 BLAKE3；不匹配直接拒绝，无任何修改。
2. 同一 IMMEDIATE 事务：
   - 写入 `tombstones(status=pending, content_hash, target_kind/id/path, reason, purge_revisions, purge_blobs)`；
   - 写入 `suppressed_fingerprints`（content_hash / node_id / path 或 source_id/revision_id）；
   - Node：删除 Node、其拥有的 Relations、其所有 Revision 元数据（forget 即显式擦除，不保留可查询历史）、wikilinks cache；Source：删除 Source 并从节点 source_ids 移除；Revision：删除指定 Revision 行；
   - 写入 audit（只含 id/hash/reason，不含正文）。
3. 事务提交后（tombstone 已持久）：
   - 删除 Vault 文件：读取前 hash 必须等于 tombstone 期望 hash；匹配才 unlink；符号链接/非普通文件/hash 不匹配 → 不删除文件，写 `quarantine_records`，tombstone 状态 `quarantined`（冲突可见）；
   - 清理 `revisions/objects`：仅删除 `revisions` 与未完成 `commit_intents` 均不引用（引用计数=0）的 blobs（共享内容保留）；记录 `blobs_removed`；
   - 索引：删除 Node/Source 投影并重算 Wikilink resolution；
   - 更新 tombstone `completed`/`quarantined` + audit。
4. 重复 Forget：同目标 + 同 hash 返回 `already_forgotten=true`（completed/quarantined）；不同 hash 明确 HashMismatch。
5. 崩溃窗口：tombstone 已写、文件未删/索引未清/Blob 未清 → 下次 Reconcile 先执行 `recover_pending_tombstones` 完成或 quarantine；已删除/已清理步骤幂等。
6. 防复活：Reconcile 对未登记文件的 path/content_hash/node_id 查 suppression，命中则拒绝采纳并记录 `suppressed_content`；被遗忘 Node 已从 state 删除，重建索引/搜索/图不能复活；Source 遗忘后 Proposal 证据校验拒绝引用。

### 证据（`forget_safety.rs` 6 项）

- `forget_requires_matching_hash_and_is_idempotent`：错误 hash 拒绝且文件/节点不变；正确 hash 后文件删除、节点不可达；重复 idempotent。
- `privacy_forget_purges_revisions_blobs_index_and_blocks_recreation`：隐私清理移除全部 revision 行与未共享 blob；搜索/rebuild 不复活；同路径重建文件不自动采纳且 health 报 suppressed_content。
- `tombstone_is_durable_before_unlink_and_recovery_completes_deletion`：只读目录使 unlink 失败后验证 tombstone 为 pending、文件仍存在；恢复权限后 reconcile 完成删除并标 completed（真实 chmod 故障注入）。
- `shared_blob_is_kept_when_still_referenced`：其他 Revision 仍引用同一 hash 时 blob 保留。
- `source_and_revision_forget_have_distinct_semantics`：Source hash 绑定/删除/节点 source_ids 清理/索引引用删除；旧 Revision 遗忘删除 blob；当前 Revision 拒绝需改为节点遗忘。
- `pending_tombstone_with_changed_file_is_quarantined_not_deleted`：期望 hash 不匹配时文件保持用户新字节、不自动采纳、health 显示 quarantine。

## 3. 残余限制与未验证

- Forget 的 `purge_revisions=false` 仍会清除 Node 的全部 revision 元数据（R1 选择显式遗忘即擦除，避免历史查询泄露；普通文件删除/归档不删历史）。
- 多目标 Profile kind（merge/split/update_relation）及多文件单 Proposal 未在 R1 实现（显式 `Unsupported`）。
- Windows 文件锁/替换语义未测；本机仅 macOS APFS 实测。
- 大规模并发写入（多进程/多设备）和云端 fencing 属 R5。
