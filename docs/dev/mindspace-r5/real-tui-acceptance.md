# 真实 TUI PTY 验收

- 脚本：`docs/dev/mindspace-r4-1/tui_r41_acceptance.py`（真实 PTY + R5 候选 `target/debug/leveler` 二进制 + 隔离 HOME/Vault + 脚本化多模态 Provider fixture）。
- 结果：`passed=true`、`failed=[]`、`requests=2`；15/15 checks ok；证据 `evidence/tui-r41.log`。
- 实际验证：真实 TUI 帧绘制；`/memory` 打开知识空间显示 MindSpace 模式/后端/布局/语言/计数；资料 tab 列出图片与扫描 PDF；运行中 OCR 行在详情显示 provider/model/usage；完成行显示 `model_derived`、页 1 来源、真实 token/费用估算、可见文本与 sources/chunks；Esc 关闭知识空间；provider 收到真实 base64 图片 data URI 且两请求到达。
- 限制/未覆盖：TUI 仅验证既有 `/memory` 展示（含后端状态可读）；R5 新 Backup/Cutover/Usage 操作面通过 CLI 提供，未在 TUI 增加图形页面；未覆盖真实多日运行、Windows/Linux 终端、真实 Provider 视觉（TUI 脚本使用本地 fixture Provider；真实 Provider 视觉已在 `real-provider-acceptance.md` 单独实测）。
