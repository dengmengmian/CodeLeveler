# Browser Capability R4 — 最终工程关闭与真实产品验收（macOS 优先）

范围：在 R3 已完成的 Scheme D（Candidate → BrowserProfile → BrowserInstance → BrowserSession → Tab/Ref/Generation）基础上，对当前产品范围做最终综合验收、真实缺陷修复、性能优化、架构复核、文档/证据、本地主线集成与清理。**本轮不发布、不推送、不打 tag、不替换安装版；Windows 真机由用户明确延后。**

## 最终候选

| 项 | 值 |
| --- | --- |
| R4 工作区 | `<WORKTREE>`（本地路径在文档中以 `<WORKTREE>` 脱敏） |
| 分支 / 提交 | 开发分支 `browser/r4-final-qualification`（已删除）→ `f564963b`（tree `94463aa1`）；产品/测试/脚本提交 `a2b00cc9`、`9f16aacc`、`f22eacfc`、`f564963b`；随后本地 main fast-forward 集成 `d3b1b37d`（验收脚本）、`e3eede37`（文档/证据）、`0bda8241`（证据日志），最终 docs-only 清理记录；见 [integration-and-cleanup.md](integration-and-cleanup.md) |
| 最终候选二进制 | `target/release/leveler` · `1.0.30 (f564963bb263)` · SHA-256 `82c71f578d53bb558411a69d1a540b0673f48f57fe14379f5eb412008c60255f` · 108,839,464 bytes |
| 构建 | 干净提交源码 `cargo build -p leveler-cli --bin leveler --release --locked`（`CARGO_PROFILE_RELEASE_STRIP=false`），构建日志 `evidence/final-gates/release-build.log`；无 dirty/UNTRUSTED |
| 安装版 | `/opt/homebrew/bin/leveler` 仍为 `1.0.30 (712a3e40b852)` SHA-256 `746674…`；未替换 Homebrew symlink / 未安装新版本 |

## 平台结论

| 平台/范围 | 结论 | 说明 |
| --- | --- | --- |
| macOS 核心产品能力 | **PASS（macOS 范围）** | 兼容矩阵、真实 Provider、业务 T01–T10、多 Agent MA01–MA10、Desktop/CLI/TUI/Server、性能/资源/61 分钟 906-cycle 0 错误 Soak、回归与门禁均有真实证据 |
| 独立第三方兼容浏览器（Brave） | **VERIFIED（macOS 临时便携官方副本）** | 官方 Brave 159.1.101.68 arm64 DMG（SHA-256 校验通过、签名 valid/Team `KL8N8XSYF4`）仅解压到隔离临时 HOME；发现 `brave:c66c1b39`、CDP 全能力、真实 Provider 任务与 Headed/Headless Profile 均通过；未系统安装，结束清理 |
| Safari 真机自动化 | **NOT_TESTED** | 本机已有用户 Safari/safaridriver 进程；未读取/修改 Remote Automation 设置、未启动或控制用户 Safari。opt-in/WebDriver 契约由确定性测试覆盖。保留用户进程未受影响 |
| ego lite 原生接入 | **UNSUPPORTED（边界保持）** | 产品预置保持 Unsupported；无新枚举/Backend；显式 `browser test` 被明确拒绝，用户既有 ego 进程未受影响；Skill 路径独立 |
| Linux | **LINUX_REAL_VALIDATION = DEFERRED** | 本机未检测到已授权真实 Linux VM/裸机（UTM 无 VM、Docker daemon 未运行且容器不替代完整桌面/OS 生命周期）；Linux Desktop Entry 解析/分类确定性测试通过，交叉 check 因缺少 `x86_64-linux-gnu-gcc` 无法执行（环境原因） |
| Windows | **WINDOWS_REAL_VALIDATION = DEFERRED_BY_USER_DECISION** | 用户明确决定后续单独进行 Windows 真机开发验收；不阻塞 macOS/Linux 判断，不伪报 PASS；见 [windows-deferred.md](windows-deferred.md) |
| 发布资格 | **NOT_GO（未走 Release/RC）** | 本轮完成 macOS R4 范围关闭；未执行完整 release/RC 发布门禁，不满足正式发布条件 |

## 关键结果

- **修复的真实产品问题**：
  1. `Browser::set_configuration` 在配置未变时仍触发整轮 OS 发现；CLI `browser list/rescan` 双重扫描；Desktop 配置刷新/轮询重复扫描。修复后同配置不重扫、显式刷新仍重扫，并由 Red→Green 测试锁定（`a2b00cc9`）。
  2. R3 遗留的 `environment` 参数描述歧义稳定复现（2/3 试验各 1 次 schema 错误）。仅在三个原生工具描述中澄清“仅 `browser_tab` 接受 `environment`，`browser_act`/`browser_inspect` 作用于 active environment，不接收该参数”；不弱化 schema、不新增工具、不做自然语言控制流（`9f16aacc`）。同一模型/任务改后 3/3 无 schema 错误、非 navigate 调用不再携带 `environment`，wall 18.6–28.9s（改前 25.7–32.8s）。
  3. 纯 clippy 语法修正 `desktop_browser.rs` collapsible-if（`f22eacfc`），行为等价；为满足最终门禁重新从提交源码构建并重跑最终候选真实验证。
- **验收口径**：最终候选 `82c71f…` 上真实 Provider（GLM 主、DeepSeek 次）完成环境切换/持久 Profile/跨进程 Resume/业务 T01–T10/多 Agent MA01–MA10/取消未知副作用/Desktop/TUI/CLI/Server/Brave/性能/资源；**False Completion = 0**（所有任务以服务端状态/页面快照/文件差异/进程记录为真值；T10 未见伪造成功，见 [remaining-risks.md](remaining-risks.md) 的 raw CDP 观察）。
- **Soak**：干净 61 分钟受控真实浏览器 Soak（修复验收 harness 自身旧 tab 累积问题后重跑；906 cycles、0 错误、0 残留、server saves 981 与 main_saves+headed 精确一致）见 [soak-test.md](soak-test.md) 与 `evidence/soak/`；监控进程/RSS/FD/TCP/磁盘/服务端计数/重复提交/残留。
- **门禁**：fmt、workspace check、workspace clippy `-D warnings`、全 workspace 确定性测试、`./dev arch`、Desktop build/test、R1/R2/R3 真实回归套件、跨平台可确定项均有最终证据；细节与最终状态见 [final-gates.md](final-gates.md)。

## 文档索引（全部必交文件）

| 类别 | 文档 |
| --- | --- |
| 总览与身份 | [README.md](README.md)、[report.md](report.md)、[source-identity.md](source-identity.md)、[implementation-ledger.md](implementation-ledger.md)、[final-gates.md](final-gates.md)、[integration-and-cleanup.md](integration-and-cleanup.md) |
| 架构与历史 | [architecture-review.md](architecture-review.md)、[historical-issue-ledger.md](historical-issue-ledger.md)、[runtime-reuse.md](runtime-reuse.md)、[remaining-risks.md](remaining-risks.md) |
| 浏览器/平台 | [browser-compatibility-matrix.md](browser-compatibility-matrix.md)、[macos-qualification.md](macos-qualification.md)、[safari-validation.md](safari-validation.md)、[ego-browser-assessment.md](ego-browser-assessment.md)、[linux-qualification.md](linux-qualification.md)、[windows-deferred.md](windows-deferred.md) |
| 性能/资源 | [discovery-performance.md](discovery-performance.md)、[performance.md](performance.md)、[resource-usage.md](resource-usage.md)、[soak-test.md](soak-test.md) |
| 契约/安全 | [tool-contract.md](tool-contract.md)、[profile-validation.md](profile-validation.md)、[permission-validation.md](permission-validation.md)、[side-effect-integrity.md](side-effect-integrity.md)、[session-resume.md](session-resume.md) |
| 真实任务 | [real-provider.md](real-provider.md)、[business-validation.md](business-validation.md)、[multi-agent-validation.md](multi-agent-validation.md)、[server-validation.md](server-validation.md)、[desktop-validation.md](desktop-validation.md)、[cli-tui-validation.md](cli-tui-validation.md)、[regression.md](regression.md) |
| 报告 | [final-report.html](final-report.html)（中文自包含离线 HTML，15 节真实数据）；脱敏结构化证据在 `evidence/` |

> 文档中的临时目录、用户名等已替换为 `<TMP>`/`<USER>`/`<WORKTREE>` 等占位；不包含 API key、真实 Cookie、用户 Profile 或浏览器二进制。证据目录通过 `.gitignore` 显式 allowlist 纳入版本控制。
