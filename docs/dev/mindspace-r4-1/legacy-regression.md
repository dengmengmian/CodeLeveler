# Legacy Memory / R3 / Coding Agent / R4 回归

## 1. 基线

R4.1 基于 main `2643890252cbdbce3edd51b0ff2ebbcd4c728a77`（R4 final），与 R4 基线 `7183ae83` 及 R4 impl `350d4cc5` 的 R0–R4 证据均保留未改动；本任务未重写 Runtime/Memory/Knowledge 既有核心，未改 FullAccess Shell / Permission Mode / Runtime sandbox。

## 2. 本次候选/最终验证结果

> 以下日志在候选提交与最终 main 上分别重跑；最终数值以 `evidence/candidate-*`、`evidence/final-main-*` 为准。

| 检查 | 结果（候选） | 证据 |
| --- | --- | --- |
| `cargo test -p leveler-memory` | PASS（250 lib + 1；R4.1 未改 memory 语义） | 候选验证日志 |
| `cargo test -p leveler-mindspace` | PASS（含 R4 assets 等全部既有 target + r41_visual 5） | 候选验证日志 |
| `cargo test -p leveler-media` | PASS（26 lib + pdf/vision 测试） | 候选验证日志 |
| `cargo test -p leveler-model -p leveler-protocol -p leveler-provider -p leveler-runtime-storage` | PASS（Provider Runtime / multimodal 协议回归） | 候选验证日志 |
| `cargo test -p leveler-app --lib` | PASS（804 passed, 4 ignored） | 候选验证日志 |
| `cargo test -p leveler-app --test mindspace_* / memory_*` | PASS（mindspace_integration 16, assets 4, disabled 1, switch 1, fail_closed 1, language 1, scheduler 2, watcher 1, memory_disabled 3, memory_integration 28, mindspace_visual 7） | 候选验证日志 |
| `cargo test -p leveler-cli --test mindspace_commands / mindspace_assets_commands / memory_commands / mindspace_visual_commands / mindspace_visual_runtime_kill` | PASS（6 / 2 / 4 / 2 / 1） | 候选验证日志 |
| `cargo test -p leveler-agent --lib` | PASS（783） | 候选验证日志 |
| `cargo test -p leveler-tui --lib` | PASS（1981 passed, 23 ignored） | 候选验证日志 |
| protocol + schema export | PASS（client-protocol 167 lib + schema export 3 等） | 候选验证日志 |
| `cargo check --workspace --all-targets --locked` | PASS | 最终候选日志 |
| `./dev arch` | PASS（50 packages, 64 rules, 0 ratchet） | 最终候选日志 |
| Desktop build / node tests / security tests | PASS（421 tests, 32 security, policy+syntax check） | 最终候选日志 |
| Clippy 受影响 crates `-D warnings` | PASS（基线 R4 `interactive.rs:12304` 已实证并修复） | `evidence/clippy-baseline-r4.log`、`evidence/clippy-candidate.log` |
| 真实 Desktop R3/R4 路径 | PASS：真实 E2E 覆盖知识空间/资料/笔记 Revision/Commit Authority；legacy memory 0；R4 既有真实过程回归见 R4 证据 | `evidence/desktop-real-run.log`、`r41-real-evidence.json` |
| 真实 TUI PTY | PASS：`/memory` 知识空间、资料详情、视觉状态/结果/来源/用量 | `evidence/tui-pty-r41.log`（最终 main 重跑） |

## 3. 未改动/未验证边界

- 未改 legacy memory 数据/迁移/双写路径；真实 Desktop 隔离 HOME 下 `legacy_memory_files=0`。
- 未对 R3 Windows/Linux 打包 Desktop 做新验收（历史 NOT_TESTED 延续）；R3 既有测试通过。
- 全 workspace 所有测试、release build、发布级 dogfood 不属于本任务范围；按项目规则记录为未执行而非失败。
