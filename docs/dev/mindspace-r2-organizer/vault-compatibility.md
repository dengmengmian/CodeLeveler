# Vault Layout Compatibility & Migration

## 1. 检测与单一 canonical layout

`layout::detect_layout(root)` 只读扫描顶层：
- 旧标记：任一 `LEGACY_VAULT_DIRS`（`00-收件箱`、`01-项目`、`02-领域`、`03-知识`、`04-资料`、
  `05-导航`、`90-模板`）存在，或 `首页.md` 存在。
- 英文标记：任一 `DEFAULT_VAULT_DIRS`（`00-Inbox`、`01-Projects`、`02-Areas`、`03-Knowledge`、
  `04-Resources`、`05-Navigation`、`90-Templates`）存在，或 `Home.md` 存在。
- `English`：仅英文/no markers；`LegacyZh`：仅旧标记；`Mixed`：两者都存在（警告）。
- canonical：`English` 用英文名；`LegacyZh`/`Mixed` 用旧中文名（`VaultLayout::canonical`），
  Organizer 只向这一个 canonical 布局生成路径，绝不把新旧两套目录都当可写目标。
- 读写/检索：reconcile/scan/search/graph/recall 基于节点路径，不依赖固定目录名；旧布局
  Vault 可继续读写、外部编辑、移动、删除、召回；`init_space` 检测到旧布局时只确保旧系统目录
  与 `首页.md`，不创建任何英文目录；检测到 `Mixed` 时显式 `Config` 错误，不自动修改文件。

## 2. 迁移预检（`leveler mindspace migrate-layout`，默认 dry-run）

`plan_layout_migration` 输出 `LayoutMigrationPlan`：
- `current_layout`/`target_layout=english`、`renames`（已存在的旧顶级目录→英文名、`首页.md→Home.md`）。
- 冲突 `LayoutConflict`（任一存在则 `can_apply=false`）：
  1. `mixed_layout`：新旧同时存在；
  2. `target_exists`：目标英文目录/Home 已存在；
  3. `pending_proposals`：任何非终态 Proposal（Pending/Approved/Deferred）；
  4. `pending_intents`：`prepared/exchanged/critical` commit intent；
  5. `pending_tombstones`：未完成 tombstone；
  6. `pending_adoptions`/`identity_conflicts`：未解决的对账状态；
  7. `path_qualified_link`：Markdown body 含指向旧顶级目录的 wikilink 目标或 Markdown 链接目标
     （裸 `[[basename]]` 允许，因为迁移不改 basename；不改写用户链接文本）；
  8. `duplicate_path`：扫到的 Markdown 路径或节点迁移后路径在 NFC/大小写折叠下冲突。
- 警告（不阻断）：布局已 English 无迁移；节点路径不在系统目录内不会自动改。

## 3. 显式应用、保真与回滚

`leveler mindspace migrate-layout --apply`（用户显式命令授权）：
1. 再次预检；有冲突返回非零错误且不修改文件/state。
2. 获取既有 MindSpace scope lease（与 commit/reconcile 协调；Busy 失败不部分执行）。
3. 顺序 `std::fs::rename` 顶层目录/Home；记录已完成列表；任一步失败立即逆序回滚已完成重命名。
4. 事务更新 `nodes.path` 顶级前缀 + 追加 `path_history(reason='layout_migration')`（Node ID、
   current_revision_id、content_hash、Revision 表、Relation 表、blob 均不变；Home 节点路径
   一并映射）；失败则回滚文件重命名。
5. 重建派生索引（从 state+Vault）；失败时回滚 state 路径 + 文件重命名并返回错误。
6. 写 audit `vault_layout_migrated`（from/to/renames/nodes_updated/hash）。
- 成功后目标布局为 English；再运行 apply 为 no-op（applied=true, nodes_updated=0）。
- 失败恢复：重命名回滚由单测 `failed_rename_rolls_back_earlier_renames_without_state_change`
  覆盖（第二个目标被占用时第一个目录恢复、state 未改、占用文件未动）；index/state 失败
  分支使用相同逆序回滚结构。
- 未自动迁移用户数据；不迁移旧 `~/.leveler/memory`；迁移不处理跨顶层目录外的用户自定义目录。

## 4. 验证证据

| 测试 | 覆盖 |
| --- | --- |
| `tests/layout_compatibility.rs`：`new_vault_initializes_english_layout_without_obsidian_dir` | 新 Vault 英文 7 目录 `Home.md`、无 `.obsidian`/旧中文目录 |
| 同上 `legacy_layout_is_detected_preserved_and_migrated_without_losing_identity` | 旧布局 init 保持；reconcile adopt；dry-run 不改；apply 重命名+路径历史+索引重建；Node ID/Revision/hash/未知 frontmatter/裸 wikilink 保持；旧 Home 字节保持 |
| 同上 `migration_conflicts_block_apply_without_modifying_files` | 路径限定链接冲突阻断；文件字节不变 |
| 同上 `mixed_layout_is_reported_and_init_refuses_dual_layout` | Mixed 报告 + init 拒绝；文件保持 |
| 同上 `pending_proposal_blocks_migration_until_resolved` | 待处理提案检测 |
| 同上 `failed_rename_rolls_back_earlier_renames_without_state_change` | 重命名中途失败回滚 |
| `tests/mindspace_commands.rs::migrate_layout_dry_run_apply_preserves_identity_and_blocks_unsafe_conflicts` | 真实 CLI 二进制 dry-run/apply/身份保持/search/冲突非零失败 |
| `tests/obsidian_compat.rs` | rename/move 稳定 ID/Revision/wikilink、未知 frontmatter、`.obsidian` 忽略、外部编辑冲突 |

## 5. 已知边界

- `Mixed` 布局不能自动合并，需人工解决后 dry-run 变可应用；路径限定旧目录链接阻断迁移（不自动改用户文本）。
- Node 迁移不自动更新尚未提交的 Proposal（预检先阻断）；旧 R2 持久化计划在迁移前应完成/取消。
- Windows/Linux 未真机验证（路径大小写敏感差异由 NFC+小写检测覆盖逻辑，未跨系统实跑）。
