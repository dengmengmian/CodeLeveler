# User Editing, Revisions & `/remember`

## 1. 用户直接笔记

`capabilities/leveler-mindspace/src/user.rs` 提供：

- `create_user_note`：校验目录/文件名/标题/正文（相对路径、无穿越/隐藏/控制字符/保留名、秘密检测、写权限策略），通过 `service.commit_proposal` 创建 Node/Vault/Revision/Index。目标路径已存在时返回冲突，不覆盖。
- `update_user_note`：要求 `base_hash` + `base_revision_id`；检查 Vault 当前文件实际 hash，发生变化返回 `conflicted` 并带回当前内容和实际 hash/revision；成功时写入新 Revision（reason `Edit`），旧版本仍可读/恢复。
- `restore_user_revision`：读取目标历史 Revision blob 内容，在当前 hash/revision CAS 下生成新的 `Revert` Revision，不删除中间历史。
- 用户写入被表示为 user-origin Proposal（自动 User 批准），复用 `KnowledgeCommitAuthority` 的唯一提交路径、恢复/冲突/审计语义；不创建第二条写 Vault 管线。
- 客户端结果包含 `status`（`applied`/`conflicted`/`failed` 等）、`node_id`、`path`、`revision_id`、`content_hash`、`expected_hash`、`actual_revision_id`、`current_content` 等，供 UI 展示真实结果并比较冲突。

## 2. `/remember`

- `interactive.rs`：`QueryMemory` 在 MindSpace 后端返回 `rollout = "mindspace"`（不打开 Legacy 存储）；`RememberMemory` 在 MindSpace 激活时调用 `remember_active`，经用户笔记路径写入 MindSpace（canonical Inbox，按语言派生文件名/标题），并发出 `MindSpaceActionFinished` 与兼容 `MemoryActionFinished`。
- MindSpace 后端激活时不触碰 `~/.leveler/memory`，不双写；Legacy 后端行为保持不变。
- CLI `leveler mindspace notes create/edit/revisions/restore/list/show` 与 Desktop 共用同一 `leveler-mindspace::user` 权威函数；CLI 冲突退出码 2，支持 `--json`。

## 3. 验证

- `r3_direct_and_attention.rs`：用户创建/编辑/CAS 冲突/恢复/历史/搜索/审计；路径、秘密、重复目标门禁。
- `r3_typed_user_note_edit_restore_read_remember_and_attention_roundtrip`（App 集成）：`/remember` 经 MindSpace、不写 Legacy、读写/版本/冲突结果符合协议。
- CLI `mindspace_commands.rs` 6 项通过，覆盖 notes 创建/编辑/冲突/版本/恢复与 auto-commit 策略。
- Desktop fixture：UI 新建、编辑保存、历史读取、恢复、外部编辑冲突并排展示且不覆盖、`/remember` 写入 MindSpace、`home/memory` 零文件、重载持久。
- 真实 Desktop：手工笔记创建/编辑/版本恢复通过；真实 DeepSeek 提案主题笔记提交后验证 Vault 文件与内容。

## 4. 残余边界

- 用户编辑冲突只保证不覆盖与可恢复；三方合并未实现（R3 不要求自动合并）。
- Markdown 内容上限 256 KiB 为协议/权威限制；超限返回错误而非静默截断（UI 对读取预览另有界并标注）。
