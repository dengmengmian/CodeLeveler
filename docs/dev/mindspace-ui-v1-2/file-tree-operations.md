# File Tree Operations

## 结论

R3 文件树操作是真实 Runtime Authority 能力，不是原型模拟：Desktop Renderer 只提交类型化命令，经 shared Bridge / IPC allowlist 校验到达 Rust `capabilities/leveler-mindspace/src/files.rs`，由原有授权、路径与原子写入机制执行。真实 Electron 已覆盖右键菜单（文件/文件夹/背景 + 键盘 ContextMenu/Shift+F10）、新建笔记目标目录树与内联子文件夹、新建文件夹、重命名/移动笔记与文件夹、复制路径、删除到回收站和恢复。

## 协议与权限链路

| 层 | 实现 |
| --- | --- |
| Protocol | `CreateMindSpaceDirectory`, `RenameMindSpaceNode`, `MoveMindSpaceNode`, `RenameMindSpaceDirectory`, `MoveMindSpaceDirectory`, `DeleteMindSpaceNode`, `DeleteMindSpaceDirectory`, `RestoreMindSpaceTrash`；`UiMindSpaceActionResult` 增加 `affected_paths`、`trash_id`；`schemas/*.json` 已更新并通过 schema drift 测试 |
| CLI Desktop Bridge | `products/codeleveler/leveler-cli/src/desktop_bridge.rs` 逐命令 allowlist 与参数结构校验，拒绝未知/非法字段 |
| App Runtime | `leveler-app/src/interactive.rs` 命令分派与事件；`mindspace/r3.rs` 映射动作结果；`projection.rs` 合并 `Vault::list_directories()` 让空目录可见 |
| Desktop IPC | `security.cjs` 校验命令类型、名称（无 `\0`/分隔符/控制字符）、目录与可选 CAS 字段、`trash_id` `op_` 前缀；`preload-mindspace.cjs` 最小暴露 |
| Capability Authority | `files.rs`：名称/相对目录校验、`authorize_write`、符号链接拒绝、`absolute_for_relative` 约束、原子写入、失败回滚、`service.reconcile()`、审计记录 |

## UI 行为

- **上下文菜单**：文件夹：在此新建笔记 / 新建子文件夹 / 重命名 / 移动到 / 复制路径 / 删除文件夹（移到回收站）；笔记：打开 / 重命名 / 移动 / 复制路径 / 删除；背景：新建笔记/文件夹等。`role=menu`，支持键盘上下/Enter/Esc 并恢复焦点；Shift+F10/ContextMenu 在树上打开。
- **新建笔记**：对话框展示目标目录树，可展开当前 Space 目录并现场内联新建子文件夹（创建后自动选中），隐藏路径选择不安全的方式被移除；确认后创建并展开/选中新笔记所在目录。
- **新建文件夹**：inline 对话框校验非法字符与已存在；创建后数据来自 Runtime 投影并可见空目录。
- **重命名 / 移动笔记**：对话框显示目标目录树；重命名/移动后 H1 与 `mkp_title` 同步、链接迁移、Node ID/Source/Revision 身份保持；成功后打开路径跟随。
- **重命名 / 移动文件夹**：递归移动子树、重算子文件相关链接、写失败回滚、受管资源目录 fail-closed；已打开笔记路径更新。
- **复制路径**：写入当前 Space 相对路径，经主进程安全剪贴板（`window.desktop.copyText`）。
- **删除**：进入 `.mindspace/trash/{nodes,dirs}` 元数据与文件；与 Forget 完全不同（详见 [delete-and-recovery.md](delete-and-recovery.md)）。
- **错误呈现**：非法名称、已存在、目标缺失、权限拒绝、符号链接、受管资产保护等以对话框内联/横幅/告警呈现，不静默吞错。

## 验证

- 真实 Electron 检查：`folder_context_menu_has_required_actions`、`new_folder_validates_name_and_creates_visible_directory`（非法字符提示）、`new_note_dialog_uses_folder_tree_and_inline_subfolder_creation`（创建 `03-Knowledge/Alpha/Beta/阿尔法笔记.md`）、`folder_rename_moves_subtree_updates_open_note_and_migrates_qualified_links`、`move_note_via_target_directory_tree`、`copy_path_writes_space_relative_path`、`rename_note_updates_path_h1_and_mkp_title_at_expected_base`、`delete_moves_note_to_vault_trash_not_permanent_forget`、`restore_last_deleted_returns_note_to_original_path`、`delete_folder_moves_directory_to_trash`、`restore_last_deleted_restores_folder`、`keyboard_context_menu_opens_and_escape_closes`、`no_renderer_errors`。
- Rust 权威测试 `capabilities/leveler-mindspace/tests/files_ops.rs`：3 PASS（目录/笔记操作保持身份与链接、目录移动重算相对深度、无写权限拒绝且恢复策略后可写）。
- `r3_direct_and_attention` 6 PASS；`obsidian_compat` 1 PASS。

## 限制

- 受管 Asset 的移动/重命名不在本轮范围；若目录含受管资源原件，目录移动会安全拒绝而不是破坏管理元数据。
- 目标目录选择限定当前 Space，未实现跨 Space 移动。
- 文件操作的显式 `operation_id` 幂等重放表未引入；重复命令以当前状态返回明确冲突/缺失错误，由 CAS 与路径检查防误写。
