# Autosave and CAS

## 结论

自动保存采用 900ms 停止输入防抖、单飞（保存中再来修改仅标记 `pendingSave`，完成后按剩余脏状态再次调度）、既有 Runtime `update_mind_space_note` 的 CAS（`expected_content_hash` + `expected_revision_id`）。冲突时**不覆盖任何一方**，暂停自动保存并保留本地草稿；真实 Electron 验收覆盖 CAS 冲突、对比、复制草稿、重载确认、采纳服务器基线再保存、未知结果提示与脏标签关闭。

## 行为契约

- **调度**：`noteDraftChanged` 标脏 → `scheduleNoteSave` 900ms；`⌘S` 立即保存；关闭脏标签可选保存并关闭/放弃并关闭/取消。
- **单飞**：同一笔记 `note.saving` 时再次保存只设置 `pendingSave` 不会并行发送；操作繁忙时自动保存延后 500ms；成功后本地 `baseHash/baseRevision` 推进到返回修订；若草稿又变则继续调度。
- **空白与完整性保护**：空内容拒绝保存；`content_truncated` 拒绝用编辑区覆盖完整文件；缺少基线 hash/revision 拒绝保存并给出重新读取提示。
- **CAS 冲突**：Runtime 返回 `conflicted` 时记录 `expectedHash`、`actualHash`、`actualRevisionId`、`serverContent`、`localDraft`；自动保存暂停；UI 显示并排 diff（仅保留变化附近 2 行与省略标记，避免长文档噪声）与操作：
  - 复制本地草稿；
  - 重新加载服务器版本（要求确认；取消保持冲突与草稿）；
  - 采纳最新服务器为基线并保存本地草稿（`adoptConflictBase`，显式重写 `baseHash/baseRevision` 后调度保存）；
  - 保持冲突（不保存）。
- **草稿恢复**：每个 Session 的活跃标签与未保存草稿（draft/savedContent/baseHash/baseRevision）写入按 session 隔离的 localStorage 快照（220ms 防抖，最多 16 个 dirty note）；切 Session 先持久化旧 Session；重载/重进恢复。冲突/重载时旧 adapter 的 unmount 通过 `discardAdapterOnUnmount` 避免把旧草稿写回。
- **失败语义**：区分显式拒绝/失败（`saveError`，可重试）与超时/断连结果未知（`saveUnknown`，不自动重放、不宣称成功）；UI 状态胶囊/标题与横幅显示真实状态。`sendAction` silent 模式让自动保存成功不刷屏。
- **关闭**：脏标签自定义三按钮对话框（保存并关闭 / 放弃修改并关闭 / 取消）；冲突时保存并关闭先解决冲突，不 silently drop。

## 真实 Electron 证据

来自 `evidence/main-validation/real-electron/acceptance.json`：

| Check | 观察 |
| --- | --- |
| `body_edit_autosaves_through_runtime_cas_without_touching_frontmatter` | 正文修改后自动保存，文档长度 573 → 591；frontmatter 不变 |
| `property_edit_replaces_only_target_line_with_crlf_and_order_preserved` | Properties 编辑通过同一 CAS 保存只改目标行 |
| `cas_conflict_preserves_both_sides_pauses_autosave_and_never_overwrites` | 状态 `conflict`；磁盘 `diskUnchanged=true`；diff 两侧存在 |
| `conflict_copy_local_draft` | 剪贴板含本地草稿 `LOCALDRAFTV12` 与上下文 |
| `conflict_reload_requires_confirmation_and_cancel_keeps_conflict` | 取消重载仍保留冲突 |
| `conflict_confirmed_reload_restores_server_version_and_clears_draft` | 重载后正文为 `SERVEREXTERNALV12`，本地草稿清除 |
| `dirty_close_dialog_offers_cancel_discard_save_and_cancel_keeps_tab` | 三个动作齐全；取消保持标签 |
| `dirty_close_save_and_close_writes_via_cas_and_closes_tab` | 保存并关闭写入 `CLOSECHECK1` 并关闭 |
| `runtime_reconcile_clean_and_notes_preserved` | 测试后 reconcile 无意外 external_edits，仅预置非法 YAML 笔记 parse_error=1 |

## 限制

- 草稿快照防抖 220ms；应用进程在修改后 220ms 内被强杀可能丢失最后这一点草稿，文件本身仍保留上次成功保存的 CAS 版本；本轮未做强杀恢复注入测试。
- 未额外引入基于模型/脚本的后台自动保存；所有写入只经 Runtime Authority。
