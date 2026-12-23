# 回归与工程门禁（最终）

## 身份前提

- 分支 `mindspace-ui-v1`，实现提交 `49ebea43`，测试补充 `ead6fd5e`，R5 Final main 同步 `cbb1bbd7`。
- 真实 Electron 验收与 closure 运行时 git HEAD 均为 `ead6fd5e237d15a66f7f3afa997c4a78b6598b53`；Runtime binary 为 worktree `target/debug/leveler` `1.0.30 (643b2c0aa554)`（Rust 源码与 R5 Final main 一致，分支后续只改 Desktop/文档）。
- 所有命令在 `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-mindspace-ui-v1` 执行；Rust 使用分支独立 `target/`。

## Desktop 检查

| 检查 | 命令 | 结果 | 证据 |
| --- | --- | --- | --- |
| Desktop Build | `npm run build`（`gen-command-policy --check` + `scripts/check.mjs`） | PASS | `evidence/validation/desktop-build.log` |
| Desktop Lint | `npm run lint`（eslint src/scripts/test，忽略 vendor） | PASS | `evidence/validation/desktop-lint.log` |
| Typecheck | `npm run typecheck`（tsc -p tsconfig） | PASS | `evidence/validation/desktop-typecheck.log` |
| Desktop Unit | `npm test`（`node --test test/*.test.mjs`） | PASS：**436 tests, 0 failed**（含新增 review label / inactive 文案 store 单测） | `evidence/validation/desktop-unit.log` |
| Real Electron Acceptance | `node products/codeleveler/desktop/scripts/mindspace-ui-v1.mjs` | PASS：**104 checks, 0 failed, 0 renderer errors, 19 screenshots** | `evidence/real-electron/acceptance.json`、`evidence/validation/real-electron-final.log` |
| Real Electron UX Closure | `node products/codeleveler/desktop/scripts/mindspace-ux-closure.mjs` | PASS：**41 checks, 0 failed, 0 renderer errors, 17 screenshots (1280×800)** | `evidence/final-electron/closure-evidence.json`、`evidence/validation/ux-closure-final.log` |
| Architecture Gate | `./dev arch` | PASS：50 packages / 64 rules / ratchet entries 0 | `evidence/validation/arch-gate.log` |

## Rust 回归

| 范围 | 命令 | 结果 | 证据 |
| --- | --- | --- | --- |
| Client Protocol | `cargo test --offline --locked -p leveler-client-protocol --all-features` | PASS：177 passed / 0 failed | `evidence/validation/rust-protocol.log` |
| MindSpace core/scale-capable | `cargo test --offline --locked -p leveler-mindspace` | PASS：137 passed / 0 failed / 1 ignored（既有 `r5_scale_benchmark`） | `evidence/validation/rust-mindspace.log` |
| App MindSpace Integration | `cargo test --offline --locked -p leveler-app --test mindspace_integration` | PASS：17 passed / 0 failed | `evidence/validation/rust-app-mindspace.log` |
| R5.1 Maintenance | `cargo test --offline --locked -p leveler-app --test mindspace_r51_maintenance` | PASS：1 passed / 0 failed | `evidence/validation/rust-r51-maintenance.log` |
| R5 Final routing | `cargo test --offline --locked -p leveler-app --test mindspace_r5_final_routing` | PASS：1 passed / 0 failed | `evidence/validation/rust-r5-routing.log` |
| Legacy Memory | `cargo test --offline --locked -p leveler-memory --lib` | PASS：250 passed / 0 failed | `evidence/validation/rust-memory.log` |
| Coding Agent | `cargo test --offline --locked -p leveler-agent --lib` | PASS：788 passed / 0 failed | `evidence/validation/rust-agent.log` |

## 其他检查

- Control-plane Desktop `npm ci` exact dependencies; vendor CodeMirror 6 generated from lock version; third-party notice preserved.
- Security: test-only local SSE provider; no production mock; fixture HOME/Vault/workspace isolated; closure changes to SQLite policy occur only inside temporary fixture to test denied Space.
- UI evidence sanitized: only synthetic fixture content; no user Vault, credentials, or real provider keys in evidence.

## 未执行 / 缺口

- 未在 `main` 工作区执行最终构建/验证（main 清理前 `LOCAL_MAIN_INTEGRATION=BLOCKED`）；分支内全部通过。
- 精确 10,000 节点真实 Electron 图谱夹具未完成；305 节点有界降级已验证；`r5_scale_benchmark`（10k，`#[ignore]`）本轮未重跑。
- 真实外部 DeepSeek Provider / 真实 Obsidian.app 同步 / Windows Linux 未重跑（见 `final-closeout-report.md`）。
- 完整 workspace check/clippy/fmt/release build 未执行（项目规则保留给发布/commit gate；本任务不做 Release/安装替换）。
- 旧 R3/R4/R4.1/R5.1 Desktop 脚本未重写为独立窗口 DOM；审计与场景迁移映射见 `legacy-e2e-migration.md`。