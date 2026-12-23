# Safari 真机自动化检查

| 检查 | 结果 | 证据/说明 |
| --- | --- | --- |
| 版本 | Safari 27.2（`27.2`）；`xcrun safaridriver --version` = `Included with Safari 27.2 (22625.2.8.11.9)` | `evidence/browser/boundaries.json` |
| 发现/身份 | LaunchServices `safari:09c73ad3`，签名 valid，protocol_hint webdriver，auto_eligible=false（永不自动，opt-in） | CLI `browser list --json` |
| Remote Automation 真实可用状态 | 未验证/未知：`defaults read com.apple.Safari AllowRemoteAutomation` 返回 `Domain not found`（只读，未写入/未运行 `safaridriver --enable`） | 未修改任何 Safari 设置 |
| 用户已有进程 | 观察前已存在用户 Safari 进程与 `/usr/bin/safaridriver -p …`（2 行）；未启动/控制/终止它们；验收结束未改动 | boundaries.json 保存计数；R4 全程未触碰该用户会话 |
| 产品契约 | WebDriver capabilities 明确 `console/page_errors/network/headless` Unsupported；`browser_inspect` 返回结构化 Unsupported；缺 Remote Automation/已配对等错误文案固定；仅 opt-in | `leveler-browser --lib webdriver` 7 tests；`verify` capability contract tests；source `webdriver.rs` |
| 真实自动化执行 | **NOT_TESTED** | 未启用/未验证 Remote Automation，且不允许修改用户设置或接管既有 Safari 会话；不把确定性契约测试冒充真机执行 |
| 结论 | Safari 不在 R4 macOS 核心关闭的已验证浏览器内；保留 opt-in 与明确拒绝语义 | 后续若用户明确授权启用 Remote Automation 并关闭现有会话，可单独做 Safari 真机专项 |
