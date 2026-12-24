# Final Main Validation（c50c754c 干净源码）

## 身份

| 项 | 值 |
| --- | --- |
| 最终源码提交 | `c50c754c43e59c83b7ae97937c78c6e5a85c5f6b` |
| 最终源码 Tree | `e12e30a0a5afa780c77af90ffc1bba1927766787` |
| 验证时 main HEAD | `c50c754c43e59c83b7ae97937c78c6e5a85c5f6b`（工作区干净；docs/dev 忽略，不参与源码） |
| Debug Runtime Binary | `target/debug/leveler`，`1.0.30 (c50c754c43e5)`，`353,360,936` bytes，SHA-256 `884d17f959b51b7db2e1f8b8a8e7fa34b4c7dbfdfe75a1efc8f598ad95a6bdf3` |
| 构建命令 | `CARGO_HOME=/tmp/v11-cargo-home cargo build --offline --locked -p leveler-cli --bin leveler`（2m38s；offline sparse 镜像缓存，未改仓库配置/Cargo.lock） |
| 运行环境 | macOS Darwin arm64，Electron 44.5.1，Node v24.13.0，rustc 1.90.0；隔离 HOME/Vault/workspace/profile + 本地测试 SSE Provider |

## 最终 main 门禁与验收

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| Desktop unit | **457 PASS / 0 fail** | `evidence/final-main/validation/desktop-unit.log` |
| Desktop build / lint / typecheck | **PASS** | `evidence/final-main/validation/desktop-{build,lint,typecheck}.log` |
| `cargo check --workspace --all-targets --locked` | **PASS**（1m42s） | `evidence/final-main/validation/workspace-check.log` |
| `./dev arch` | **PASS**（50 packages / 64 rules / 0 ratchet） | `evidence/final-main/validation/arch-gate.log` |
| V1.1 real Electron | **68 checks / 0 failed / 0 renderer error / 17 screenshots** | `evidence/final-main/real-electron/acceptance.json`、`run.log`，二进制版本 `1.0.30 (c50c754c43e5)` |
| UI V1 regression | **104 checks / 0 failed / 0 renderer error / 19 screenshots** | `evidence/final-main/ui-v1/acceptance.json`、`ui-v1.log` |
| UX closure regression | **42 checks / 0 failed / 0 renderer error / 17 screenshots** | `evidence/final-main/ux-closure/closure-evidence.json`、`ux-closure.log` |
| final visual regression | **15 checks / 0 failed / 0 renderer error / 40 screenshots + gallery** | `evidence/final-main/final-visual/visual-evidence.json`、`final-visual.log` |
| Rust 定向回归（同源码提交，离线） | `leveler-mindspace --lib` **53 PASS**；`leveler-client-protocol --all-features` **177 PASS**；`leveler-app --test mindspace_integration` **17 PASS** | `evidence/final-main/validation/rust-mindspace-lib.log`、`rust-protocol.log`、`rust-app-mindspace.log` |

## 主线集成与清理

- 源码分支 `mindspace-ui-v1-1` 以 fast-forward 合入本地 `main`（`b14512cf..c50c754c`），未 force/reset/stash/覆盖并行改动；集成前 main 工作区干净、无其他 worktree 变更。
- 验证后移除 `products/codeleveler/desktop/node_modules` 临时拷贝、测试临时 HOME/profile、临时 cargo 配置与 `mindspace-ui-v1-1` worktree/分支；保留 main `target/` 构建产物（ignored，非提交内容）与 `docs/dev/` 报告证据（按流程精确 `git add -f` docs-only 提交）。
- 未 Push / Tag / Release，未替换 `/opt/homebrew/bin/leveler`，未修改用户真实 Vault。
