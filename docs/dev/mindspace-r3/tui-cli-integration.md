# TUI & CLI Integration

## 1. TUI `/memory` MindSpace 模式

- 当 `QueryMemory` 回答 `rollout = "mindspace"` 时，`memory::apply_status` 激活 `mindspace` 状态机，`/memory` 覆盖层切换到 Knowledge Space 模式（标题“知识空间 · MindSpace 模式”）；Legacy 模式路径与文案保持。
- 显示 Space 名/ID/后端/布局/输出语言、统计（笔记/待确认/待应用/暂缓/冲突/待处理）、Watcher/Capture/Dream 状态与最近错误。
- 三个 tab：`1` 笔记（列表/过滤输入 `/`/详情/滚动），`2` 提案（列表/详情/批准 `a`/拒绝 `x`/暂缓 `d`/恢复 `u`/提交 `c`），`3` 待处理（详情/解决 `s`/暂缓 `d`/忽略 `x`/重开 `o`/重评 `e`）；`Tab` 切换，`Esc` 逐级返回并最终关闭恢复会话。
- 所有查询带 `query_id` 并由相关事件匹配；查询/列表定时刷新有界；动作 20s 超时显示 unknown 且不伪造成成功；重新评估异步事件更新。
- 特有修复：Applied/Rejected 目标的派生 conflict 不再显示（见 `approval-center.md`）。

## 2. CLI

新增/扩展于 `leveler mindspace`：

- `notes list|show|create|edit|revisions|restore`：经 `leveler-mindspace::user` 与 Commit Authority；冲突退出码 2，`--json` 输出结构化结果。
- `issues list|show|resolve|defer|ignore|reopen`：操作持久 issue，带 revision CAS。
- `auto-commit [--paths ...] --mode on|off [--json]`：显式策略开关并报告/应用。
- 既有 `init/status/reconcile/rebuild-index/nodes/graph/search/health/observations/proposals/migrate-layout/forget` 保留；CLI 帮助列出全部子命令。

## 3. 真实 PTY 验收（`docs/dev/mindspace-r3/tui_pty_acceptance.py`）

隔离 HOME/Vault + fixture HTTP Provider，真实 `target/debug/leveler` binary 在真实 PTY 中：

1. 启动真实 TUI 并提交一个 turn；Capture 产出 Observation，Dream 经 fixture tool-call 生成一个 Pending `create_node` 提案（中文文件名通过既有语言门禁）。
2. `/memory` 打开 Knowledge Space；等待并验证 Space 状态加载（Space 名、mindspace 后端、布局 english、语言 zh、Watcher/Capture/Dream 行、tab 与计数）。
3. 笔记列表加载 `Home.md`；Enter 打开预览并看到 `Home.md` 正文；Esc 返回。
4. 按 `2` 进入提案：列表显示 Pending 提案与目标路径；Enter 打开详情显示状态/风险/证据 Observation 文本；`a` 批准→等待详情显示 `状态: approved`；`c` 提交→Vault 出现 `03-Knowledge/部署窗口说明.md` 且正文包含预期内容，详情显示 `状态: applied` 且无冲突误报。
5. 按 `1` 返回笔记列表，选择并预览刚提交的笔记正文；Esc 关闭 Knowledge Space，恢复会话且此前 `PTY_OK` 对话可见。
6. 结果为 `passed: true`，17 项检查全 PASS；日志 `evidence/tui-pty-final.log`。首轮脚本失败证据保留于 `evidence/tui-pty-first-attempt.log`。

## 4. 限制

- TUI PTY 验收在 macOS 终端环境执行；Windows/Linux 真机未测。
- TUI 支持核心列表/预览/审批/待处理，桌面完全自定义编辑与图谱在 Desktop 提供，TUI 不重复实现编辑器。
