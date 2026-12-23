# R5.1 全量工程回归报告

## 结论

分支 `mindspace-r5-1`（基于 main `a4358a53`，合并 main 新提交 `258e25c8`，HEAD `b625916b`；生产代码与 `fbc2deab` 相同，之后仅测试脚本修正）上，本轮触及层的 **check / clippy / arch / schema / 选定单元与集成测试 / 真实 Desktop / 真实 Obsidian / TUI PTY / Release 规模 / 真实 Provider A/B** 均通过。未执行整个 workspace 全量测试与外部 Release 实验室门禁；全局 `cargo fmt --all --check` 仍因 4 个未修改的基线文件失败（非本轮引入，见下）；Phase 6 长时项按用户指示暂缓。全部原始命令输出在 `docs/dev/mindspace-r5-1/evidence/`。

## 环境

- macOS Darwin 25.6.0 arm64（8 核），Rust 1.90.0，Node 24.13.0，Electron 44.5.1（隔离临时 profile/workspace），真实 Obsidian 1.9.12（隔离 `--user-data-dir` 与 HOME），真实 Provider `deepseek/deepseek-flash`（API key 仅经 `DEEPSEEK_API_KEY` 环境变量，不落盘/不打印）。
- 隔离 HOME/Vault/State/workspace；未修改用户正式 Vault、配置、安装的 `/opt/homebrew/bin/leveler`。

## 门禁结果

| 门禁 | 命令/范围 | 结果 | 证据 |
| --- | --- | --- | --- |
| Formatting（本轮文件） | `rustfmt --edition 2024 --check` 全部本轮改动/新增 `.rs` | **PASS** | `fmt-check-final.log`；逐文件脚本无输出 |
| Formatting（全仓库） | `cargo fmt --all -- --check` | **FAIL（基线漂移）**：4 个未修改文件 `capabilities/leveler-mindspace/src/{proposal.rs,user.rs}`、`capabilities/leveler-mindspace/tests/r3_direct_and_attention.rs`、`products/codeleveler/leveler-cli/tests/mindspace_commands.rs`（已核对 `a4358a53` 同样失败） | `fmt-check-final.log` |
| Workspace check | `cargo check --workspace --all-features --offline --locked`（merge 后） | **PASS** | `workspace-check-post-merge.log` |
| Clippy | 受影响 6 crate `--all-targets`（merge 后） | **PASS，0 warnings** | `clippy-post-merge.log`（merge 前 `clippy.log` 亦 0） |
| 架构边界 | `./dev arch`（merge 后） | **PASS**（50 packages, 64 rules, ratchet 0） | `arch-gate-final.log` |
| Schema | `cargo test -p leveler-client-protocol --features schema --test schema_export` | **PASS 3/3**（client_command/runtime_event/ui_session_snapshot） | `schema-check.log` |
| Rust 测试（核心能力） | `cargo test -p leveler-mindspace`（48+6+5+1+1+9+6+5+17+10+2+4+12；1 ignored = r5_scale） | **PASS 126，failed 0** | `test-leveler-mindspace.log` |
| Rust 测试（存储） | `cargo test -p leveler-runtime-storage -p leveler-storage` | **PASS 287，failed 0**（1 ignored） | `test-storage.log` |
| Rust 测试（协议） | `cargo test -p leveler-client-protocol --all-features` | **PASS 177，failed 0** | `test-client-protocol.log` |
| Rust 测试（App MindSpace 选定） | `cargo test -p leveler-app --test mindspace_switch/disabled/fail_closed/watcher/integration/assets/visual/scheduler/language` + `memory_disabled_integration` + `mindspace_r51_maintenance` + `mindspace_integration`（含新中文 fallback 测试） | **PASS 39，failed 0**（merge 后 `mindspace_integration` 17 + `mindspace_r51_maintenance` 1 复跑 PASS） | `test-app-mindspace.log`, `test-app-final.log`, `test-post-merge-app.log` |
| Rust 测试（CLI MindSpace） | `cargo test -p leveler-cli --test mindspace_r5_commands/mindspace_commands/mindspace_assets_commands/mindspace_visual_commands/mindspace_visual_runtime_kill` | **PASS 15，failed 0**（含真实 SIGKILL 恢复 1） | `test-cli-final.log` |
| Rust 测试（TUI 全量） | `cargo test -p leveler-tui` | **PASS 3225，failed 0**（44 ignored，merge 前；merge 不改 TUI 源码） | `test-tui.log` |
| Organizer 确定性门禁 | `cargo test -p leveler-app --lib deterministic_corpus_gate_evaluation` | **PASS 1/1** | `test-organizer-deterministic.log` |
| Desktop 单元/lint/typecheck | `npm test` / `npm run lint` / `npm run typecheck` | **PASS 422 / 0 errors / PASS**（含新增 IPC 安全测试） | `desktop-unit-final.log` |
| Release 构建 | `cargo build --release --offline --locked -p leveler-cli`（merge 后，commit `fbc2deab`） | **PASS**（7m40s） | `release-build-post-merge.log`；产物 `target/release/leveler` 107,184,384 bytes |

## 真实环境与产品验收

| 验收 | 结果 | 证据 |
| --- | --- | --- |
| Desktop 产品闭环（真实 Electron + DeepSeek） | **PASS**（merge 后最终复跑，`passed=true`, `page_errors=[]`）：Legacy→UI 启用→真实回合/提案审批提交→新会话召回两代号→备份创建/校验（11 文件 573.8 KB）→修改 Vault→恢复预检/确认/apply/displaced 保留→Token 成本页（12 requests, 74,279 input, 2,058 output, 20,224 cached, 54,055 fresh, 538 reasoning, $0.0109/10,889 micro-USD）→1600×1000/1280×800/960×600×浅/深主题布局（全部 doc=0,page=0）→回滚→再启用→reload 持久化 | `desktop-real/r51-real-evidence.json` + 20 张截图，`desktop-real-final.log` |
| Desktop 验收脚本假失败修复 | 脚本曾把已应用 `create_relation` 证据中引用的代号误当 pending 提案（产品页面显示该提案 pending、按钮正常）；修正为必须存在批准/提交应用按钮后才命中，复跑 PASS；失败证据保留不隐藏 | `desktop-real-harness-failure.{json,log}`，`desktop-product-validation.md` |
| 真实 Obsidian 双向兼容 | **PASS 26/26**（merge 后复跑，隔离 Obsidian profile/vault） | `obsidian/r51-obsidian-evidence.json` + 截图，`obsidian-validation-final.log` |
| TUI PTY 视觉/资料链路 | **PASS**（merge 后复跑，`passed=true`, `failed=[]`, 2 provider requests） | `tui-pty-final.log` |
| Organizer 成本 A/B | **PASS**：基线 3 轮中位 total 385,727、quality 91.1%；优化 v3 3 轮中位 total 266,393（**−30.94%**）、fresh −67.05%、quality 97.6%、safe 100%；保留失败迭代/波动日志 | `organizer/*.log`，`organizer-ab-results.md` |
| 全任务生命周期 A/B（真实 Provider） | **PASS**：3 模式×7 任务；Legacy/MindSpace 召回/更新/2 编码全对，Disabled 召回 0/2（预期）；MindSpace vs Legacy 总 Token −18.63%、Fresh −34.17%、成本 −18.46%；完整 100/10 矩阵 NOT_RUN | `lifecycle/lifecycle-ab.json`，`lifecycle-token-ab.md` |
| Release 规模 | **1k/5k/10k PASS**（100% 正确，10k search p95 ≤2.37ms, recall 0.57ms, graph 9.18ms）；**20k 默认保护**明确 truncated warning；**20k raised cap**（25000）PASS（100% 正确，search p95 ≤1.25ms, recall 0.65ms, graph 23.53ms, RSS 349MB） | `scale/scale-*.json`，`release-scale-benchmark.md` |
| 继承 Desktop R3/R4/R4.1 基线 | 已在初始环境恢复阶段真实运行通过并保留证据；本轮最终候选**未再次逐项复跑这三套旧脚本** | `desktop-r3/`, `desktop-r4/`, `desktop-r41/` |

## 未在本报告执行（不属于 PASS）

- `cargo test --workspace --all-features` 全量测试（项目 `verify` 配置排除/需要外部依赖的 scope 未全部跑）；仅受影响 crate/target 与 TUI 全量。
- 外部 Release 实验室 `release_check.py` / `rc_check.py`、release build 确定性门禁、真实多 Provider/dogfood/browser 等（Phase 6 用户指示暂缓；Release 流程需单独授权）。
- Windows / Linux / 跨平台、真实断电/ENOSPC 注入、恶意 Prompt Injection/OCR 在线对抗样本（详见 `remaining-gaps.md`）。

## 基线问题与真实性说明

- 全局 fmt 失败由 4 个既有未修改文件引起（用 `git show a4358a53:...` 导入临时文件后 `rustfmt --check` 复现失败）；本轮文件格式全部通过。
- 一个 post-merge Desktop 假失败已定位为验收脚本匹配过宽（不是产品 UI 回归），修复脚本并保留前后证据；产品页面上的 VECTOR pending 提案、证据与按钮均正常。
- Lifecycle 初始脚本曾因 sibling HOME/workspace 导致模型可从 `..` 读到 Vault/state/session DB 而绕过召回，且 `lang=en` 与中文查询不匹配；修正隔离布局与语言后同时暴露并修复了 `recall_fallback_terms` 前缀挤占缺陷（先红后绿集成测试）。旧结果存档 `lifecycle-ab-prefix-english-config.json`，不用于最终结论。
