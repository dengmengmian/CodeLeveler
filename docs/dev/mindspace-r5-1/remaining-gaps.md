# R5.1 剩余缺口与边界（最终）

## 总体状态

| 状态 | 结论 |
| --- | --- |
| IMPLEMENTATION COMPLETE | 是（分支 `mindspace-r5-1`；见 `integration-and-cleanup.md`） |
| VALIDATION COMPLETE | 本地功能/真实环境/规模/安全回归均有可复现证据；Phase 6 长时项按用户指示暂缓；完整 100/10 A/B 矩阵未跑 |
| COMMITTED | 是（本地分支 commit，未 push） |
| INTEGRATED | **否 / 未合入本地 main**（main 有并行会话未提交的 TUI 改动且运行中的 daemon，本轮未改动其工作区） |
| RELEASED / INSTALLED | 否（按任务要求未 push/tag/release，未替换 `/opt/homebrew/bin/leveler`） |

## 必须披露的未完成/部分项

1. **Phase 6（24h 稳定性 + 3 自然日 Dogfood）DEFERRED / NOT_RUN**：用户明确要求放到最后、暂缓执行。`scripts/r51_runtime_soak.py` 已准备但未启动 24h；3 日 Dogfood 无数据。见 `long-running-stability.md`, `real-dogfood-report.md`。
2. **全任务 Lifecycle A/B 完整矩阵 NOT_RUN / PARTIAL**：实际执行 3 模式 × 7 任务（真实 Provider），不是 100 对话 + 10 编码任务；单次运行，单模型 `deepseek/deepseek-flash`。结论仅对 7 任务烟雾集成立；`lifecycle-token-ab.md`。
3. **20k 规模默认上限**：产品默认 `max_scan_files=10,000`（`DEFAULT_MAX_SCAN_FILES`），真实 20k Vault 会明确 `truncated` warning（`file limit 10000 reached`），不完整索引。20k 压力基准是在基准 harness 显式 `R5_SCALE_MAX_SCAN_FILES=25000` 下完成；产品 TOML 当前未暴露该配置项。10k 默认规模完整通过；见 `release-scale-benchmark.md`。
4. **跨语言召回不是语义检索**：MindSpace recall 为词法 FTS + 同语言 fallback（已修复中文自然语言查询前缀挤占主题词：全查询均匀抽样 ≤24 项）。中文查询命中英文笔记（`lang="en"`）仍可能无结果；本轮最终真实验收均使用 `lang="zh"` 与中文/英文兼容提示。若需跨语言语义召回属 R6/后续能力，不伪造为已支持。
5. **全 workspace 测试未运行完整矩阵**：按项目验证策略与时间，执行了受影响 crate/target、TUI 全 3225 测试、CLI MindSpace 测试、协议 schema、workspace all-features check、clippy affected、arch、Desktop/Obsidian/Provider/规模真实验收；未运行 `cargo test --workspace --all-features` 全量以及 Release 实验室/`release_check.py`/`rc_check.py`（另有 Phase 6 暂缓）。
6. **基线 fmt 漂移**：`cargo fmt --all -- --check` 仍因 4 个既有未改文件失败（`capabilities/leveler-mindspace/src/proposal.rs`、`user.rs`、`tests/r3_direct_and_attention.rs`、`products/codeleveler/leveler-cli/tests/mindspace_commands.rs`）；本轮所有改动 Rust 文件 rustfmt 检查通过。基线漂移不是 R5.1 引入，未擅自格式化范围外文件。见 `full-regression-report.md`。
7. **Windows / Linux、跨平台崩溃恢复与 Soak 未测**：仅在 macOS arm64 实测；Windows/Linux 无证据，按 R5 范围外/R6 前置。
8. **安全对抗与加密边界**：
   - 未做真实恶意 Prompt Injection / 恶意 OCR / Markdown 对抗样本的在线 Provider 测试；覆盖为确定性 corpus gate、拼接框架测试、不可信数据包装与隔离。
   - Backup/Restore 是本地明文快照（BLAKE3 manifest 校验，非加密存储）；依赖用户本机磁盘安全；恢复默认阻断原数据覆盖并要求显式 replace，禁用复活需确认。
   - 未做真实 ENOSPC/只读文件系统/断电注入；恢复有 staging 与回滚路径、预检磁盘检查与单测。
9. **Desktop 首次配置仍需 CLI/TOML**：`mindspace init` 与 `[mindspace]` 初始 Vault/state 路径属于一次性的初始化/配置步骤；Desktop 已覆盖之后启用/回滚、备份恢复、用量、审批等日常操作，但首次“零 CLI”初始化未实现。
10. **桌面端 UI 文案本地化**：知识页仍随既有桌面 `renderer.mjs` 使用中文文案；模型内容/召回语言由 `lang` 与任务语言决定；未补完整英文 UI 本地化。
11. **Obsidian 覆盖范围**：真实 Obsidian 1.9.12 隔离 profile / 基础 vault 双向验证 26/26 通过；未覆盖社区插件生态、第三方同步客户端（iCloud/Syncthing）、移动端 Obsidian、所有 `.obsidian` 配置变体。
12. **客户端/主机并行改动集成**：main 当前有另一会话未提交的 多个 TUI/锁文件修改及运行中的 daemon，本轮按“保留并行改动”原则没有在 main 工作区执行 merge/checkout；分支 `mindspace-r5-1` 已提交并合并了 main 的新 commit `258e25c8`，可在 main 清理/合入这些并行改动后快进。见 `integration-and-cleanup.md`。

## 非阻塞说明（已记录）

- Organizer 优化 3 轮真实 A/B 中 R2 出现 1 次真实 Provider 传输错误 + 1 个更新冲突回归样本，已按规则保留在 `organizer-ab-results.md`；最终中位质量 97.6%≥96%，总 Token −30.94%，Fresh Input −67.05%，安全 100%。
- Legacy/MindSpace 生命周期 A/B 的 dream 触发频次不对称（测试配置导致的真实产品默认差异）与 Disabled 对照 7 个 legacy 文件统计口径已记录在 `lifecycle-token-ab.md`，未隐藏。
- Desktop/Obsidian/Provider 证据都是真实应用/真实 Provider 单次采集；非模拟结果，但也不等同长期稳态统计。
- `mindspace_visual_runtime_kill` 等 SIGKILL 恢复测试与故障注入单测均通过；真实断电仅按上文列为未测。
