# R2 实现范围

基线：main `9e44d328`（包含 R1-A `27fca3fb`、R1-B `d1db043a`+`0af443ad` 与 R1 集成记录）。分支 `browser/r2-universal-compatibility`，Worktree `CodeLeveler-browser-r2`。

| 文件 | 改动 |
| --- | --- |
| `capabilities/leveler-browser/src/verify.rs`（新） | 签名/身份/能力/验证事实类型；`VerificationStore` 指纹缓存、单飞锁、attempt 防迟到覆盖、刷新失效；任一非 Supported 能力（Unsupported/Unverified）标记 Partial |
| `capabilities/leveler-browser/src/platform.rs` | macOS Security.framework 只读代码签名（identifier/team/flags/ad-hoc/validity）；Linux 系统路径所有者/可写性；macOS framework Chromium 检测；`inspect_application_path`（`.app`/executable 解析）；Linux/Windows 发现记录签名评估；macOS 已知非浏览器 URL Handler 在签名校验前过滤（性能） |
| `capabilities/leveler-browser/src/discover.rs` | 开放候选模型（product Option）、Brave 预置开放为通用 CDP 候选、Chromium 引擎布局检测、身份信任评估、`BrowserSelection`/`BrowserConfiguration`/`CustomBrowser`、手动候选合并与 alias 去重、候选 ID 解析、指纹含签名/ctime/ino、`automation_default` 通用候选、`candidates_summary` 含候选 ID、`fingerprint_now` |
| `capabilities/leveler-browser/src/session.rs` | 配置句柄与热更新、Selection 解析/完整错误、身份新鲜度检查、首次使用 Live 验证（`via_live_session`）、独立测试连接（临时 Profile RAII 清理）、取消、能力门控与 Unsupported 记忆、`BrowserIdentity` 输出、状态含候选/产品/协议/能力 |
| `capabilities/leveler-browser/src/cdp.rs` | `protocol/version`、`Browser.getVersion`、逐域 enable 协商（部分能力）、域缺失 Unsupported 门控、退出错误结构化 |
| `capabilities/leveler-browser/src/webdriver.rs` | `protocol=webdriver`、Safari 前置条件/退出错误结构化 |
| `capabilities/leveler-browser/src/error.rs` | 新增 `LaunchExited`/`ProtocolFailed`/`IdentityChanged`/`Prerequisite` 类型化错误 |
| `capabilities/leveler-browser/src/types.rs`, `backend.rs`, `error.rs`, `lib.rs` | `SelectedTarget`、`BrowserStatus` 身份/能力、`ActionOutcome.browser`、后端协议/版本接口与 re-export |
| `domains/coding/leveler-tools/src/tools/browser.rs` | `browser` 参数支持候选 ID；拒绝路径形值；结果输出真实浏览器身份；描述更新；仍为三个工具 |
| `products/codeleveler/leveler-app/src/global_config.rs` | `[[browser.custom]]` 解析/校验、候选 ID 默认值、`browser_configuration()` |
| `products/codeleveler/leveler-app/src/browser_config.rs` | 选项/发现视图含签名/身份/验证状态；`view_for_browser`；`save_default` 兼容；手动添加/移除/默认清理；`restart_required` 清空；语言字段 |
| `products/codeleveler/leveler-app/src/lib.rs`, `config_manager.rs`, `interactive.rs` | LoadedConfig 携带 BrowserConfiguration；turn/ reload 热应用；diff 比较完整浏览器配置；移除 browser restart_required |
| `products/codeleveler/leveler-cli/src/desktop_browser.rs`, `desktop_bridge.rs` | 共享 probe Browser 句柄；browser settings/add/remove/test-start/cancel；Bridge Drop 取消测试；事件输出 |
| `products/codeleveler/leveler-cli/src/browser_cmd.rs`, `cli.rs`, `main.rs` | 新增 `leveler browser list/rescan/test` 同源诊断入口 |
| `products/codeleveler/desktop/src/main.cjs`, `preload.cjs`, `renderer.mjs`, `styles.css` | 选择器/手动添加/移除 IPC 校验；发现列表测试连接/取消/设置默认/移除/添加按钮；验证/身份/能力详情；中英文文案；取消/迟到结果处理 |
| `products/codeleveler/desktop/scripts/r2-browser-settings.mjs`, `r2-browser-window-close.mjs` | 真实 Electron/Runtime R2 验收脚本 |
| `capabilities/leveler-browser/tests/r2_discovery.rs`, `r2_selection.rs`, `r2_real_browser.rs`；`leveler-app/tests/browser_r2_config.rs`, `browser_r2_manual.rs` | 确定性/真实 opt-in 测试 |
| `docs/USAGE.md`, `docs/USAGE.zh-CN.md` | 用户配置/零配置/手动/CLI 说明 |

未新增 crate、未新增 Browser 工具、未新增数据库、未修改 Runtime/CUA Driver/MuxLayer。
