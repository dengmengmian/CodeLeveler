# R2 最终独立验收门禁

证据目录：`docs/dev/browser-capability-r2/evidence/`。记录时间：2026-12-22（CST）。最终产品提交 `e2b6cba1`（tree `2b1720df`，含本地最新 main `f1753ad0` 非破坏性合并 `b2b5e367`），release 二进制 `1.0.30 (e2b6cba175f2)`，SHA-256 `3acfae485ebca6f9665073966201277f8c89a5dbdb866db4786838d521ff428e`；本地 main 集成/清理记录见 `integration.md`。

| 门禁 | 状态 | 依据 / 证据位置 |
| --- | --- | --- |
| SOURCE_IDENTITY | PASS | `source-identity.md`、`evidence/source-identity.txt`（clean tree 构建、canonical path/common git dir/remotes/R1 ancestry/安装版未变） |
| R1_ANCESTRY | PASS | `27fca3fb`、`d1db043a`、`0af443ad`、`9e44d328` 均为 HEAD 祖先；`evidence/source-identity.txt` |
| R1_REGRESSION | PASS | `regression.md`；`evidence/real-browser-acceptance.log` 12/12；`evidence/r1b-desktop-validation.log`；浏览器/工具/安全/清理测试 |
| IMPLEMENTATION | PARTIAL | macOS R2-A–F 全部实现并真实验收；Windows Authenticode 发布者校验未实现（保守 Unknown），Linux/Windows 实机与交叉编译未完成。见 `implementation.md`、`trust-model.md`、`evidence/cross-platform.txt` |
| ARCHITECTURE_COMPLIANCE | PASS | `./dev arch` PASS（50 packages/64 rules/0 ratchet）；`architecture.md`；无新 crate/第二 Registry/Runtime/权限系统 |
| CANDIDATE_IDENTITY | PASS | `candidate-identity.md`；`r2_discovery` 8、`r2_selection` 6、`selection` 10；真实双 CFT 候选 + Brave 候选 + 手动候选 |
| IDENTITY_TRUST | PARTIAL | macOS 真实验签/Team/Bundle/来源 PASS（`evidence/discovery-macos.log`）；Linux 所有权规则确定性；Windows Authenticode 未实现（DEFERRED）；`trust-model.md` |
| UNKNOWN_BROWSER_DISCOVERY | PASS | 隔离 HOME 标准目录自动发现真实 Brave `brave:631b35fd`（`evidence/cli/list-brave.json`）；确定性未枚举 Vivaldi/Helium/引擎布局候选 |
| GENERIC_CDP_COMPATIBILITY | PASS | 真实 Brave 159.1.101.67 通用 CDP 验证 + 真实页面操作（`evidence/real-browser-brave.log`、`evidence/provider/P03/P04`）；无新 BrowserProduct/专用 Backend |
| PROTOCOL_VERIFICATION | PASS | 按需探测、隔离临时 Profile、首次 Live 复用（`via_live_session=true`）、类型化失败、真实 CFT/Brave/ego(Partial|热运行全支持)/损坏程序；`protocol-negotiation.md`、`evidence/cli/test-ego-partial.json` |
| CAPABILITY_NEGOTIATION | PASS | 15 项能力事实、CDP 逐域协商/部分能力、WebDriver 观测 Unsupported、Session 操作前门控、Unverified→Partial；单元/真实测试；`capability-matrix.md` |
| VERIFICATION_CACHE | PASS | 真实 Brave 测试连接缓存复用（`R2_REAL_CACHE_REUSE`）与显式重测新鲜（D06）；并发单飞/失败重试；`verification-cache.md`、`evidence/real-browser-brave.log` |
| CACHE_INVALIDATION | PASS | 指纹含 path/version/size/mtime/ctime/ino/签名；替换/升级/卸载失效测试；真实文件变更测试；`verify.rs`、`r2_selection.rs` |
| RUNTIME_REFRESH | PASS | 发现刷新/Live 保留/热配置/重新扫描 0 进程；Desktop R2/R1-B 脚本；真实 Provider 热配置无需重启 |
| MANUAL_BROWSER_ADD | PASS | Desktop 真实 Slow + 真实 Brave 手动添加→测试连接→配置持久化；CLI/config 手动解析/去重；`evidence/desktop-validation.log`、`r2-browser-settings*.png`、`browser_r2_manual` 2 |
| MANUAL_BROWSER_REMOVE | PASS | 移除配置清默认、保留应用与无关配置；Desktop 脚本与 `browser_r2_manual`；`evidence/desktop-validation.log` |
| CONFIG_BACKWARD_COMPATIBILITY | PASS | `[browser].default` 历史产品、空配置零配置、候选 ID、`[[browser.custom]]` 校验；`browser_r2_config` 4、真实配置样本 P01/P03/P04 |
| DEFAULT_SELECTION | PASS | 选择规则确定性 + 真实默认缺失结构化错误/显式 Brave/chrome；`DEFAULT_SELECTION` 样本 P04/P05 |
| TOOL_EXPOSURE | PASS | 仍 `browser_tab/browser_act/browser_inspect` 3 工具；`leveler-tools` browser 8、Provider tool list |
| TOOL_SCHEMA_COMPATIBILITY | PASS | 历史产品选择/参数兼容；仅增候选 ID 说明与 outcome 身份行；loaded_schema_tokens=904（R1-B 886） |
| PERMISSION_CONTRACT | PASS | Full/Auto/Restricted 既有测试；无第二权限审批；metadata guard/network gate 未放宽；`regression.md` |
| ENVIRONMENT_ISOLATION | PASS | R1 child env 白名单测试；隔离 0700 临时 Profile；真实临时 Profile 清理；`evidence/real-browser-brave.log` |
| BROWSER_PROCESS_CLEANUP | PASS | R1 测试 + 真实 Brave 0→0 + P10 Chrome 13→0 + Desktop 取消/窗口关闭 + CLI 测试后 0；`evidence/window-close.json`、Provider 样本 |
| SESSION_LIVENESS | PASS | `status`/`is_live` 断开识别；刷新/热配置保留 Live；真实 crash/lifecycle 测试 |
| CANCELLATION | PASS | 后端取消/锁等待取消/迟到 attempt 保护/Desktop 取消/Provider SIGINT 恢复；`evidence/provider/P10_cancel_recover.json` |
| EXTERNAL_CONTENT_BOUNDARY | PASS | browser 工具结果含 `[EXTERNAL DATA …]`；真实 Provider external_markers 全样本覆盖；不宣称完整网络出口隔离 |
| DESKTOP_VALIDATION | PARTIAL | 最终 release 真实 Electron R2 + R1-B + window-close 脚本 PASS；脱敏截图 `evidence/r2-browser-settings-*.png`、`r2-real-manual-browser.png`、`r1b-browser-discovery*.png`；原生系统文件选择对话框本身未自动驱动（通过正式 IPC 路径链路验证，见 `desktop-validation.md`），故该子项未执行并保留缺口 |
| CLI_TUI_VALIDATION | PASS | `leveler browser list/rescan/test [--json]` 真实 release；`evidence/cli/*`；同源能力、只读 list/rescan、测试连接取消；未新增模型工具 |
| REAL_KNOWN_BROWSER | PASS | CFT 12/12 acceptance（`evidence/real-browser-acceptance.log`）+ Provider 零配置/诊断/多 Tab |
| REAL_NON_PRESET_BROWSER | PASS | 真实 Brave 159.1.101.67（DMG SHA-256 记录于 `real-browser.md`；valid KL8N8XSYF4）；CLI 验证/表单/Desktop/Provider P03/P04；`evidence/real-browser-brave.log` |
| REAL_ZERO_CONFIGURATION | PASS | 无 `[browser]`/无 wrapper/无注入；真实 OS 发现 → CFT → 首次使用 Live 探测 → 3 原生工具 → 服务端 POST；P01 |
| REAL_PROVIDER_VALIDATION | PARTIAL | `real-provider.md` + `evidence/provider/*.json`（最终统一 release 重跑）；P01/P02 合并零配置文件、P03/P04 第三方/显式、P05 默认缺失、P07 诊断、P08 多 Tab、P09 启动失败、P10 取消恢复、P11 Skill 共存均 PASS；P09/P10 首轮模型未按原生专项约束样本保留 `evidence/provider/initial-failures/` 并重跑；P12 由 P08 单启动与真实 Brave 缓存复用覆盖；P06 真实 Safari 观测能力样本未执行（SAFARI NOT_TESTED），由能力契约/门控确定性测试覆盖 |
| BUSINESS_COMPLETION | PASS | 表单服务端 POST + DOM 双重事实（ada/ivy/jia/zoe/leo/mia/noah）；P07 真实诊断输出；P09 准确失败报告 |
| FALSE_COMPLETION | PASS | 真实计数 0：所有完成样本核对服务端/DOM；P09/P10 失败或取消样本准确报告未完成，不宣称成功 |
| PERFORMANCE | PASS | `performance.md`、`evidence/performance.json`：CLI 8.95ms；发现扫描 76.46–86.75ms（修复 468ms 非浏览器签名开销后，剩余为真实安全签名校验）；首次导航 526–646ms（含探测），后续 1–23ms；验证 CFT ~761ms/Brave ~852ms；3 工具 +18 schema tokens；无每请求/每工具扫描 |
| MACOS_VALIDATION | PASS | 本机 macOS arm64（Darwin 27.2.0）真实发现/浏览器/Desktop/CLI/Provider/清理全链路证据 |
| WINDOWS_VALIDATION | DEFERRED | 无真实 Windows 环境；`cargo check --target x86_64-pc-windows-msvc` 因缺 Windows C 头文件失败（`evidence/cross-platform.txt`）；Authenticode 未实现 |
| LINUX_VALIDATION | DEFERRED | 无真实 Linux 环境；`cargo check --target aarch64-unknown-linux-gnu` 因缺 `aarch64-linux-gnu-gcc` 失败（`evidence/cross-platform.txt`）；XDG/所有权规则确定性测试保留 |
| SAFARI_VALIDATION | NOT_TESTED | 不修改用户 Safari Remote Automation；保持 opt-in/WebDriver 契约与 WebDriver capabilities 测试；未启动真实 Safari（P06 未执行） |
| DETERMINISTIC_GATE | PASS | `evidence/deterministic-gate.txt`：fmt/check/clippy -D warnings/workspace tests（6441 passed, 0 failed）/affected tests（browser 84+8+6+10、app 5+4+2、tools 8、CLI 27）/arch（50 packages, 64 rules）/Desktop build+lint 全 PASS；含合并 main 的 2 个 Mindspace 文件格式化与 lease 测试夹具修复 |
| CLEAN_SOURCE_BUILD | PASS | 干净产品提交树构建；`cargo build --release -p leveler-cli --bin leveler --locked`；版本 `1.0.30 (e2b6cba175f2)`；无 `-dirty`/UNTRUSTED |
| FINAL_CANDIDATE_IDENTITY | PASS | `source-identity.md`、`evidence/source-identity.txt`（二进制 SHA-256 自动读取） |
| LOCAL_COMMIT | PASS | `94b5846c`（实现）、merge `72e4dc21`、`4a49305a`（Desktop 重复添加脚本）、`d5d28b46`（Partial 分类）、`1e746d23`（发现优化）、merge `b2b5e367`（合并最新 main `f1753ad0`）、`e2b6cba1`（集成收口）+ 文档/证据提交；见 `integration.md` |
| LOCAL_MAIN_INTEGRATION | PASS | fast-forward 本地 main；最终 main HEAD/tree 与祖先/并行成果核验见 `integration.md` 与 `evidence/cleanup.txt`（仅 docs 追加） |
| CLEANUP | PASS | 专项 worktree/临时分支/测试服务/临时 Profile/测试应用副本/临时脚本清理；见 `integration.md` 与 `evidence/cleanup.txt` |
| INSTALLATION_UNCHANGED | PASS | `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12` 未变 |
| R2_ENGINEERING_CLOSURE | PARTIAL | macOS 全链路工程完成并真实覆盖；Windows Authenticode/跨平台实机与交叉编译缺口明确保留，不能宣称全平台工程完全关闭 |
| R2_PRODUCT_VALIDATION | PASS | macOS 真实 CFT + 真实 Brave 第三方 + Desktop/CLI + 真实 Provider 全链路（`real-browser.md`、`desktop-validation.md`、`real-provider.md`） |
| R2_OVERALL_CLOSURE | PARTIAL | macOS R2 产品目标与第 23 节关闭条件全部满足（无核心回归/无 False Completion/真实第三方与零配置通过）；整体工程因 Windows Authenticode 与 Windows/Linux 实机缺口保留 PARTIAL，不宣称全平台完全关闭 |
| OVERALL_RELEASE_READINESS | NOT_READY | 未执行 R3/R4 发布专项；未 push/tag/release/替换安装版；Windows/Linux/Safari 平台缺口记录于 R4 |