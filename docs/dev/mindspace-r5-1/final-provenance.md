# R5.1 最终集成 Provenance

## 环境与工具链

| 项 | 值 |
| --- | --- |
| 平台 | macOS 26.6.2 (25G83), arm64 |
| Rust | rustc 1.90.0 (1159e78c4 2025-09-14) / cargo 1.90.0 |
| Node / Electron | Node v24.13.0 / Electron 44.5.1 |
| Provider | DeepSeek `deepseek/deepseek-flash` via `api_key_env=DEEPSEEK_API_KEY`（key 未写入仓库/日志） |
| 集成 Worktree | `/Users/mengmian/Develop/app/CodeLeveler-r5-1-integration` |
| 构建目录 | `CARGO_TARGET_DIR=/Users/mengmian/Develop/app/CodeLeveler-r5-1-integration/target`（与 main target 隔离） |

## 本轮执行的验证命令与结果

所有原始输出保存在 `evidence/final-integration/`：

| 日志 | 命令 / 说明 | 结果 |
| --- | --- | --- |
| `workspace-check.log` | `cargo check --workspace --all-targets --all-features --locked --offline` | PASS（1m43s，0 warnings） |
| `clippy.log` | `cargo clippy -p leveler-mindspace -p leveler-storage -p leveler-app -p leveler-cli -p leveler-client-protocol -p leveler-runtime-storage -p leveler-tui --all-targets --offline --locked -- -D warnings` | PASS（0 warnings） |
| `arch-gate.log` | `./dev arch` | PASS（50 packages / 64 rules / 0 ratchet） |
| `fmt-touched-files.log` | `rustfmt --edition 2024 --config skip_children=true --check` 对双方改动文件 | PASS |
| `fmt-check.log` | `cargo fmt --all -- --check` | FAIL：5 个未修改既有基线文件（proposal.rs, user.rs, r3_direct_and_attention.rs, r3.rs, mindspace_commands.rs） |
| `fmt-baseline-check.log` | 在 `ecd7f5ca` 基线提取同 5 文件 `rustfmt --check` | 5/5 均基线失败 |
| `schema-check.log` | `cargo test -p leveler-client-protocol --features schema --test schema_export` | PASS 3/3 |
| `test-client-protocol.log` | `cargo test -p leveler-client-protocol --all-features` | PASS 177 |
| `test-leveler-mindspace.log` | `cargo test -p leveler-mindspace` | PASS 126（1 ignored） |
| `test-storage.log` | `cargo test -p leveler-runtime-storage -p leveler-storage` | PASS 287（1 ignored） |
| `test-app-mindspace.log` | 12 个 MindSpace/Memory test targets | PASS 67 |
| `test-organizer-deterministic.log` | `cargo test -p leveler-app --lib mindspace::organizer_eval::deterministic_corpus_gate_evaluation` | PASS 1 |
| `organizer-prompt-cost.log` | `organizer_prompt_cost_composition_measurement --nocapture` | PASS（124 samples） |
| `test-cli.log` | 5 个 mindspace CLI test targets | PASS 15 |
| `test-tui.log` | `cargo test -p leveler-tui --offline --locked` | PASS 3233（44 ignored，57 targets） |
| `test-coding-agent.log` | `cargo test -p leveler-agent --lib` | PASS 788 |
| `desktop-unit.log` | `npm test` | PASS 422 |
| `desktop-lint-typecheck-build.log` | `npm run lint` / `typecheck` / `build` | PASS / PASS / PASS |
| `debug-build.log` | `cargo build -p leveler-cli --offline --locked`（debug 验收二进制） | PASS |
| `tui-pty.log` | `python3 docs/dev/mindspace-r4-1/tui_r41_acceptance.py` | PASS 15/15，`passed=true`，`requests=2` |
| `organizer-real-provider-smoke.log` | `real_provider_organizer_smoke_zh_en --ignored --nocapture --test-threads=1` | PASS 1（4 samples，exact 100%，gate errors 0） |
| `desktop-real.log` + `desktop-real/` | `r51-mindspace-desktop.mjs`（真实 Electron + Bridge + Runtime + DeepSeek；隔离 HOME/Vault/workspace） | PASS（`passed=true`, `page_errors=[]`, 20 screenshots, 12 layout 全 0） |
| `release-build.log` | 最终 clean 源码 release 构建 | 见下方“最终二进制身份” |

## 真实验收关键观测

- Desktop：`space_id=sp_01mah1er31eyp9ryqe20esmgvx`，代号 `LUMEN-MXZW5ZUC`/`VECTOR-MXZW5ZUC`，`recall_answer_contains_zh=true`、`recall_answer_contains_en=true`、`reload_persistence=true`、`page_errors=[]`、`passed=true`。
- Desktop 验收脚本在结束时留下一个由该测试启动的 debug runtime 子进程（PID 31486）和临时目录（脚本 `rm` 失败被 catch）；已按测试归属单独 SIGTERM 并删除 `~/.leveler-r51-real-CRY2RY` 与 `/private/var/folders/.../T/leveler-r51-real-work-DhmFkG`；未触碰用户 daemon PID 21201 等。
- TUI PTY：`/memory` 打开知识空间、资源 tab、运行中/完成 OCR 行、扫描 PDF 页码来源、Esc 关闭、provider 收到真实 image data URI，全部 PASS；临时目录 `/tmp/r41tui-lq46_gsv` 已删除。
- Organizer smoke：`new_r2_plus_organizer` 4 samples exact 100%、filename_language 100%、path_english 100%、gate_errors 0、meaningless 0；历史 124 样本 3 轮 A/B 结果原样保留。

## 证据完整性与脱敏

- 历史 `docs/dev/mindspace-r5-1/` 151 文件与源目录逐字节一致；`EVIDENCE_MANIFEST.json` 121 项 SHA-256 全部匹配。
- 历史与新证据目录密钥扫描：`sk-`、Bearer、`ghp_`、AWS key、私钥头等 0 命中；无真实用户 Vault/Memory/凭据。
- 历史 `candidate-manifest.json` 保留原始 `fbc2deab` 候选身份与 NOT INTEGRATED 状态，不被篡改；本轮最终身份由本套报告与下方记录补充。

## 最终二进制身份

| 项 | 值 |
| --- | --- |
| 构建源码提交 | `ff00c2de2b9129a0c2445018a601a487ed0bc339`（R5.1 报告/证据提交；Tree `85708e9c3fb68376ce1bcc39dce2e9b8e02269ef`；产品树与验收提交 `8d54bd97` 相同） |
| 构建时工作区 | clean（`git status --porcelain=v1` 为空；`--offline --locked`） |
| 构建命令 | `CARGO_TARGET_DIR=/Users/mengmian/Develop/app/CodeLeveler-r5-1-integration/target cargo build --release --offline --locked -p leveler-cli` |
| 构建耗时 | 3m01s（复用已编译依赖的 clean rebuild；首次完整重建 10m21s 因未跟踪日志使版本带 `-dirty`，已废弃并重跑） |
| 版本 | `1.0.30 (ff00c2de2b91)`（无 dirty 标记） |
| 大小 | 107,465,920 bytes |
| SHA-256 | `82a2806bf944cc3efe2213a223dedff61aa8bc5b14fe9a73d7ee60af4e935ca5` |
| 构建时路径 | `/Users/mengmian/Develop/app/CodeLeveler-r5-1-integration/target/release/leveler`（集成 worktree 清理后不存在） |
| 稳定副本 | `/Users/mengmian/Develop/app/CodeLeveler-r5-1-final/leveler`（同 SHA-256、同 version） |
| 原始日志 | `evidence/final-integration/release-build.log`；首次废弃日志 `release-build-attempt1-dirty.log` |

说明：验收用 debug 二进制在提交前的候选工作区构建（当时存在未跟踪验收日志与本地 node_modules 链接，`--version` 带 `-dirty`）；仅用于功能验收，不作为最终身份。最终身份以本表在已提交 clean 源码 `ff00c2de` 上重建的 release 二进制为准。本身份补记提交仅修改 `docs/dev/mindspace-r5-1/`，不改变产品树；最终 main HEAD/Tree 见最终答复与 `git log -1`。
