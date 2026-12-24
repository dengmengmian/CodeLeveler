# Delete and Recovery

## 结论

删除是**可恢复移入 Vault 内回收站**，与 MindSpace 的永久受限 Forget 语义严格分离。笔记与文件夹删除都通过 typed Runtime protocol 在 Rust Authority 内以原子重命名移入 `.mindspace/trash/`，写 JSON 元数据；出现错误即失败并保留原文件。真实 Electron 验证删除后文件不在原位置、以 `op_...json` + 内容形式位于回收站，可恢复到最后删除前路径，且文件夹删除/恢复保留结构。

## 实现

- **回收站位置**：`.mindspace/trash/nodes/` 与 `.mindspace/trash/dirs/`；每次操作生成 `op_...` ID，保存元数据（原始相对路径、名称、操作时间等）与文件/目录实体。
- **笔记删除**：`delete_node` 校验目标存在与路径安全、符号链接拒绝、授权后可恢复移动；返回 `trash_id` 与 `affected_paths`；不调用 Forget 移除受管原件。
- **文件夹删除**：`delete_directory` 递归移动安全工作区目录；受保护系统目录、隐藏管理目录、受管资产保护规则拒绝危险路径。
- **恢复**：`restore_trash` 读取元数据，目标原路径已被占用时明确失败（不覆盖现有内容）；否则原子移回并清理元数据；最后 reconcile + 审计。
- **UI**：菜单文案明确“移到回收站”；删除确认展示影响（命中链接/子项等）；底部恢复入口恢复最近删除；成功/失败有可见反馈；UI 不显示永久销毁按钮，不冒充 Forget。

## 真实 Electron 证据

| Check | 观察 |
| --- | --- |
| `delete_moves_note_to_vault_trash_not_permanent_forget` | 回收站出现 `op_...json` 与 `op_...md`；原路径不再存在 |
| `restore_last_deleted_returns_note_to_original_path` | 恢复到 `01-Projects/阿尔法笔记.md` |
| `delete_folder_moves_directory_to_trash` | 回收站出现 `op_...` 目录与 `op_...json` |
| `restore_last_deleted_restores_folder` | 文件夹与子树恢复成功并可再次导航 |
| `runtime_reconcile_clean_and_notes_preserved` | 删除/恢复循环后 reconcile 无身份冲突，节点计数正确 |

Rust：`files_ops` 与 `forget_safety` 6 PASS、`vault_consistency` 12 PASS，确保安全回收站与既有 Forget 策略互不混淆；`r5_backup` 16 PASS 保持 Vault 备份/切换一致。

## 限制

- 回收站目前是 Vault 内受管目录，不提供自动过期清理或跨设备同步语义；用户可在产品内逐个恢复最近删除（本轮 UI 暴露“恢复最近删除”，尚无回收站历史列表 UI）。
- 恢复冲突时不自动覆盖当前占用路径；错误提示用户保留当前文件。
