# Markdown 编辑、Revision 与 CAS

## 阅读/编辑模式

- 阅读模式：`renderMarkdown` allowlist DOM 渲染；显示前 `stripMarkdownFrontmatter` 仅剥离开头 `---\nmkp_version:...---` 的 MKP 身份 frontmatter（保留普通用户 frontmatter）；标题与首个 H1 相同则避免重复显示；支持 `onWikilink` 按钮渲染。
- 编辑模式：标题下不重复放“编辑笔记/对照原始资料/局部图谱”按钮，只保留顶部工具栏「编辑」/「完成」和格式栏；进入编辑挂载 CodeMirror 6 adapter，draft 不自动覆盖 Vault。
- `⌘E` 切换模式；`⌘S` 保存；编辑工具栏提供 `B` / `H` / `[[ ]]` / 行内代码格式操作，通过 adapter 选区操作，进入同一 dirty → CAS 保存链。

## 草稿与未保存保护

- 每次 CodeMirror 文档变化经 adapter `onDocChange` 更新 `note.draft`、`note.dirty = draft !== savedContent`，同步更新工具栏/标签圆点/状态栏，并 220ms debounce 写入按 session 分隔的 localStorage workspace snapshot。
- 切换 Tab 不清草稿；关闭 dirty 笔记 Tab 前确认，取消保留；退出应用前主进程检查 `unsavedDrafts`，退出提示明示数量与下次打开恢复，但草稿仍需用户确认后保存。
- 重启后按 snapshot 恢复 `mode:'edit', dirty:true, focusEditor:true`，保留 `baseHash/baseRevision/savedContent`；保存仍走同一 CAS 命令。
- `loadSessionState` 切换会话前清理 pending persist timer 并按旧 `state.sessionFor` 落盘，避免旧草稿写入新 session key。

## 保存与冲突语义

保存命令为既有类型化 `update_mind_space_note`：

```json
{
  "type": "update_mind_space_note",
  "session_id": "...",
  "space_id": "...",
  "node_id": "nd_...",
  "content": "...",
  "expected_content_hash": "<sha256 base>",
  "expected_revision_id": "rev_..."
}
```

- 无 `baseHash/baseRevision` 或 `content_truncated` 时拒绝编辑/保存并提示，不覆盖完整文件。
- 成功：Runtime 返回 applied / unchanged 等结果，刷新权威详情（content/hash/revision）、banner 与 Revision 列表；冲突：保留本地草稿并显示双栏比较（本地草稿 vs 服务器当前版本 + 基线/实际 hash/revision），提供“重新加载服务器版本”和“基于最新内容继续编辑”两种显式选择。
- 外部 Obsidian 修改由 Runtime watcher 受理并刷新内容；编辑中 dirty 草稿不被外部修订静默覆盖，冲突/`externalChanged` 状态可见。验收覆盖外部文件修改、CAS 冲突不覆盖 Vault、保留本地草稿、重新加载、采纳新基线后保存。
- Revision 历史读取 `read_mind_space_revision`/详情列表，按修订恢复调用 `restore_mind_space_revision`（带当前 base hash/revision，经确认对话框），恢复为新 Revision 而非改写历史；验收覆盖 revision 列表与恢复。

## 持久化 revision 验收

`editor_dirty_state_visible`、`draft_preserved_across_tab_switch`、`unsaved_draft_not_written_to_vault`、`controlled_editor_save`、`revision_history_visible`、`revision_restore`、`external_edit_reconciled_by_watcher`、`cas_conflict_*`、`reopened_draft_saved_through_authority`、`desktop_restart_restores_unsaved_draft`、`restored_frontmatter_remains_valid` 全部 PASS。

## 限制

- 不自动保存：为避免绕过用户审阅/CAS 语义，编辑修改只保留本地草稿，保存由用户显式触发（工具栏/`⌘S`）。
- 大于 256 KiB UI 显示上限的笔记只读并明确提示，不提供截断保存。
- 测试用的 CDP 多行 insertText 差异记录见 [editor-adapter.md](editor-adapter.md)，产品真实逐键输入路径无损坏（验收 diff 验证插入文本与换行完全匹配）。
