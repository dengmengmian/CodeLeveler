# Legacy Regression (R1)

## 1. 结论

`LEGACY_MEMORY_REGRESSION = PASS`

- 全部 R0 冻结命令在当前候选重新执行成功；`./dev arch` PASS（50 packages / 64 rules / 0 ratchet）。
- 未修改 `runtime/*`、`domains/coding/*`、旧 `[memory]` 配置/默认行为、旧 `/memory` 命令语义；未读写 `~/.leveler/memory/`。

## 2. 基线 vs 最终结果

| 命令 | 基线（f99c5fed） | 最终（08b6cf89） | 差异原因 |
| --- | --- | --- | --- |
| `cargo test -p leveler-memory` | 256 lib + 1 namespace = 257 PASS | 248 lib + 1 namespace = 249 PASS | 删除无生产调用 `dream_lock.rs` 的 24 项测试；新增 16 项共享原语测试（coordination 4、path_safety 4、CJK 5、tokenized FTS 2、schema version 1） |
| `cargo test -p leveler-app --test memory_integration` | 28 PASS | 28 PASS | 无变化 |
| `cargo test -p leveler-app --test memory_disabled_integration` | 3 PASS | 3 PASS | 无变化 |
| `cargo test -p leveler-app --lib memory` | 24 PASS | 24 PASS | 无变化 |
| `cargo test -p leveler-tui --lib memory` | 38 PASS | 38 PASS | 无变化 |
| `cargo test -p leveler-cli --test memory_commands` | 4 PASS | 4 PASS | 无变化 |
| `cargo test -p leveler-app --test manual_review memory` | 2 PASS | 2 PASS | 无变化 |
| `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | 6 PASS | 6 PASS | 无变化 |
| `./dev arch` | PASS（49 packages/62 rules） | PASS（50 packages/64 rules） | 新增 mindspace 包边界与 runtime/domain 禁止规则 |

总计 Legacy 确定性测试：`249 + 28 + 3 + 24 + 38 + 4 + 2 + 6 = 354` 项全 PASS，0 failed；基线 362 项差额 8 = 移除 24 项 dead-code 测试 + 新增 16 项原语测试。

## 3. MindSpace 关闭/未初始化行为

- 默认 `MindSpaceConfig.enabled = false`；仓库普通启动路径未引用 `leveler-mindspace`（仅 CLI `leveler mindspace` 显式命令与测试使用）。
- `mindspace_commands::status_is_disabled_by_default_and_creates_nothing`：真实二进制在临时 HOME 运行 `leveler mindspace status --json` → `initialized=false, enabled=false, index_status=not_initialized`，且 `~/Documents/MindSpace` 与 `~/.leveler/mindspace` 均未创建。
- 旧 `leveler memory status --json` 在同一临时 HOME 仍报告配置的 `rollout=record_only`，行为未变。
- `MindSpaceService::open_existing` 在 state 不存在时返回 `NotInitialized`，不创建目录（`status` 只读）。

## 4. 证据文件

- `evidence/baseline-*.log`：R1.0 在基线重新执行的全部日志与环境信息。
- `evidence/final-*.log`：当前候选全部 Legacy 回归、MindSpace 测试、CLI 测试、clippy 与 `./dev arch` 日志。
- `evidence/baseline-environment.txt`：基线 commit/tree/toolchain/installed 版本。

## 5. 未验证

- 全 workspace 测试/全 workspace clippy/release build/真实 Provider dogfood/Desktop 真实 UI/Windows/Linux/Beta 发布门禁未在 R1 运行（按 R0 计划留给相应阶段/门禁）。
