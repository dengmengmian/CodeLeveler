# R5 Readiness 更新

## 状态

R4.1 核心视觉能力已实现并完成本地真实模型/真实 Desktop/TUI 验证；R5（Organizer token 优化等）**未开始**，本轮不修改 R5 职责、不迁移旧记忆、不做全局组织器性能重写。

## 可供后续使用的事实

- 统一视觉派生 chunks/sources（`model_derived`、`claimed`、真实页码、Provider/Model/Prompt/Schema/输入 SHA）已进入既有 FTS/Recall/Organizer Proposal 路径。
- 视觉任务有单一持久日志、明确状态、授权、预算、取消/恢复/Forget 语义；真实 SIGKILL 与在途 Forget 已验证。
- 真实模型在 10 类自建样本上全部内容检查通过（含表格行列、图表数值/峰值、流程图/架构图箭头方向、未知标记、扫描多页与混合 PDF）。
- Clippy 在受影响 crate `-D warnings` 通过；基线 `interactive.rs:12304` 既有 R4 redundant_closure 已实证并安全修复。

## 进入 R5 前仍需注意/未验证

| 项 | 状态 |
| --- | --- |
| 真实 Anthropic / 其他 Provider 视觉线路 | NOT_TESTED |
| 真实复杂/低质量样本分布（手写、低清拍照、极多页/超大文件压力） | 未覆盖 |
| Windows/Linux Desktop、正式打包安装 | NOT_TESTED |
| Provider 账单逐笔对账 | NOT_TESTED（仅估算） |
| 单页渲染独立 CPU 超时 | 未单测；资源边界已实现并测试 |
| R5 Organizer token 优化 | 未开始；需另行立项授权 |
| 真实模型/网关长期稳定性与成本回归 | 仅当次/当次样本观测 |

## 结论

`R5_READINESS = READY`（就 R4.1 交付边界与已知证据而言）；上述 NOT_TESTED/未覆盖项必须随 R5 或独立专项继续跟踪，不得被本轮 PASS 声称覆盖。
