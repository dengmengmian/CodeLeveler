# Security and Permissions

## 结论

R1–R4 的新增表面均在既有信任边界内实现：Renderer 不直接写 Vault/SQLite；文件操作经 typed protocol、Desktop IPC allowlist、CLI Bridge allowlist 与 Rust Authority 四层校验；Markdown 不直接 `innerHTML` 不可信内容；YAML 仅解析校验并保留原始字节；外部链接协议白名单；符号链接、路径穿越、受管资产目录与受保护目录均 fail-closed。本轮未修改 FullAccess 权限模型或既有 Shell allow 规则。

## 攻击面与措施

| 边界 | 措施 |
| --- | --- |
| Markdown → DOM | `marked` lexer 后手写 DOM allowlist；原始 HTML 以文本呈现；不直接使用未清理 `innerHTML`；链接协议白名单；`rel=noopener noreferrer`；高亮 class 严格白名单解析 |
| Frontmatter YAML | `yaml` 仅校验/读取值；不反序列化执行任意 tag；非法 YAML fail-closed 保留源码；编辑只替换计算出的原始跨度，不重写其它字节 |
| 文件操作协议 | 新 8 命令在 protocol/schema/CLI Bridge/Desktop IPC 逐层校验；类型、名称（禁 `\0`、`/`、`\`、控制字符/非法 Windows 字符）、目录、可选 `expected_hash`/`expected_revision_id`、`trash_id` `op_` 前缀；未知字段/类型拒绝 |
| 路径安全 | Rust `files.rs` 校验相对路径、拒绝绝对/`..` 越界、`path_exists_no_follow` 拒绝符号链接、目标必须在已授权 vault 根内；受保护系统目录/隐藏管理目录不允许作为普通目标 |
| 授权 | 复用 `authorize_write` / owner 权限；`files_ops` 测试在 `deny_owner` 策略下验证拒绝写入，恢复策略可写；非 Full 权限不因 UI 名称/渲染层声明扩大 |
| 原子与回滚 | 原子写入 + 目录移动失败回滚 + reconcile；名称冲突/目标缺失明确失败；重命名/移动保持 Node ID 与审计 |
| 删除/恢复 | 仅移入 `.mindspace/trash`，不是永久删除；恢复目标被占时拒绝覆盖；不使用 Forget 路径 |
| 受管资产 | 目录操作检测受管 assets 目录/原件并 fail-closed；资产读取经 `read_mind_space_asset` 限制 `max_chunks`/原始字节，不直接暴露文件系统 |
| Renderer 隔离 | preload 最小暴露，命令经 `validateMindspaceEnvelope`；主进程新增 `desktop:mindspace-copy-text` 只接受字符串写系统剪贴板；资产协议 allowlist 显式包含 vendor bundle，未开放任意路径读取 |
| 剪贴板 | 复制路径/代码/草稿经受控 IPC 或浏览器 API；不记录敏感内容到日志 |
| 外部链接 | 仅安全协议；`javascript:`/`vbscript:`/`file:` 等拒绝；外链新窗口加 `noopener noreferrer` |
| 依赖 | 新增 `yaml 2.8.2`（ISC）、`highlight.js 11.11.1`（BSD-3-Clause），版本锁定，离线打包到受控 vendor，已更新 `THIRD_PARTY_NOTICES.md`；无额外网络运行时依赖 |
| 测试隔离 | 所有真实验收使用独立 HOME/Vault/State/Profile；未触碰用户真实 Vault/凭据；模型 Provider 仅本机 fixture SSE |

## 验证证据

- 真实 Electron `markdown_gfm...safety`、`relative_link...`、`missing_wikilink...`、`invalid_yaml_*`、`no_renderer_errors` 均 PASS。
- Rust `files_ops` 覆盖授权拒绝与恢复；`forget_safety` 6 PASS、`vault_consistency` 12 PASS、`r5_backup` 16 PASS。
- `cargo clippy ... -- -D warnings` PASS；workspace check PASS；architecture gate PASS（未引入产品逻辑进共享核心）。

## 未覆盖 / 注意

- 仍按产品契约在非 Full 模式保护 `secrets/`、hooks/permissions 写入等既有边界；本轮没有放宽。Windows 路径/符号链接语义未在 Windows 实测。
- 文件操作没有模型自由文本驱动控制流；权限/错误不吞。未执行独立第三方渗透测试；结论来自本轮触达攻击面与自动化/源码审计。
