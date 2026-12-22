# Legacy Memory & Coding Agent Regression

## 1. 范围

R3 新增 MindSpace 交互/协议与用户编辑路径时，必须保持：
- 默认 `[mindspace].enabled = false` 时 Legacy Memory 路由、数据、CLI、TUI `/memory` 原有行为不变。
- R2 的单后端路由与 fail-closed 不变，MindSpace 启用时不双写 Legacy。
- Coding Agent/TUI/Desktop 既有功能与测试无回归。
- FullAccess Shell 保持现有行为，不新增 Vault Shell 写隔离（任务明确要求，非 R3 阻塞；残余风险见 R2 文档与 `report.md`）。

## 2. 执行的回归

| 套件 | 结果 | 证据 |
| --- | --- | --- |
| `cargo test -p leveler-mindspace`（含 R1/R2 全部：forget_safety、proposal_commit、vault_consistency、search_and_index、layout_compatibility、obsidian_compat、performance、R3 6 项） | PASS（见 precommit / final candidate 日志） | `evidence/precommit-validation.log`、候选验证日志 |
| `cargo test -p leveler-app --test memory_disabled_integration --test memory_integration` | PASS（见 precommit 日志） | `evidence/precommit-validation.log` |
| `cargo test -p leveler-app --test mindspace_disabled --test mindspace_switch --test mindspace_fail_closed --test mindspace_language --test mindspace_scheduler --test mindspace_watcher` | PASS（见 precommit 日志） | `evidence/precommit-validation.log` |
| `cargo test -p leveler-tui --lib` | 1979/1979 PASS（历史日志；最终候选复跑） | `evidence/final-rust-validation.log` + 候选日志 |
| `cargo test -p leveler-cli --test mindspace_commands` | 6/6 PASS | `evidence/precommit-validation.log` |
| `cargo test -p leveler-client-protocol --features schema --test schema_export` | 3/3 PASS | `evidence/precommit-validation.log` |
| Desktop `node --test test/*.test.mjs` | 421/421 PASS | 终端输出；历史测试集包含既有文件/安全/会话/内存/审批回归 |
| `./dev arch` | PASS（50 packages / 64 rules / 0 ratchet） | `evidence/precommit-validation.log` |
| 既有真实 Provider R2 闭环 | PASS | `evidence/real-provider-r2-legacy.log` |

## 3. 关键兼容性检查

- `memory::apply_status` 仅在 `rollout == "mindspace"` 时激活新模式；Legacy `memory.rs` 原处理分支保持；`memory::close` 清理 MindSpace 状态并回到 Conversation。
- `QueryMemory` MindSpace 模式不打开 Legacy store；`RememberMemory` 路由 MindSpace 时不写 `memory/`；真实 Desktop 与 App 集成均断言无 legacy 文件。
- `would apply` 的自动提交只在显式开启的 MindSpace Space 内进入 `commit_proposal`，不改变 R2 默认关闭语义。
- FullAccess Shell：未新增任何 shell 命令解析/路径拦截规则；shell 行为保持原样（任务给定边界）。
- 结构：`runtime/` 与 Coding domain 未引入产品/知识空间依赖；`./dev arch` 通过。

## 4. 未测平台/边界

- Windows/Linux 真机 GUI/PTY 未测。
- 长时间 soak 未在本轮重复。
