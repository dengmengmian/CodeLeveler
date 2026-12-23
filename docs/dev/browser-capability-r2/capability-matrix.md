# R2 能力事实与真实浏览器矩阵

## 能力状态模型

`BrowserCapabilities { protocol, facts: [ { name, state: Supported|Unsupported|Unverified, detail } ] }`
- 默认按协议契约建立理论支持集合；CDP 探测逐项确认/否定；WebDriver 明确不支持观测与 headless。
- 会话操作前检查协商结果：显式 Unsupported → 直接返回 `Unsupported`（含浏览器名+原因），不让模型等待协议超时；真实操作返回 Unsupported 时记忆到 Session。
- 状态区分：理论支持（协议契约）、已实现（Backend 方法）、已确认（探测/真实操作）、尚未验证（Unverified，单次超时）、明确不支持（Unsupported）。

## 已实现能力清单

`navigate, tabs, snapshot, click, fill, type, press, select, scroll, screenshot, console, page_errors, network, headless, shutdown`
- CDP：上述由探测/真实操作确认；缺失域或明确协议错误→Unsupported；单次超时→Unverified。
- WebDriver（Safari）：`console,page_errors,network,headless` Unsupported；其余按契约；`browser_inspect` 返回结构化 Unsupported。

## 真实浏览器矩阵（macOS arm64，2026-12-22）

| 产品 | 版本 | 发现来源 | 身份验证 | 协议 | 实际能力 | 自动使用 | 手动使用 | 证据 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Google Chrome for Testing（dogfood 路径） | 159.0.8154.112 | Launch Services | ad-hoc 签名（Registered 预设放行） | CDP Chrome/159.0.8154.112 | 全部 15 项 Supported（探测+真实操作验证） | VERIFIED 自动（零配置） | VERIFIED | real-browser.md / real-provider.md |
| Google Chrome for Testing（/Applications） | 159.0.8154.112 | Launch Services | ad-hoc | CDP | 同上（同产品另一候选保留） | ELIGIBLE（未选为最佳） | VERIFIED | evidence/discovery-macos.log |
| Chromium（/opt/homebrew/bin/chromium wrapper） | n/a（悬空 wrapper） | PATH | Unknown/Unverified | 提示 CDP | 未执行 | 不自动 | PATH 显式候选 | discovery-macos.log |
| Brave Browser（隔离 DMG 提取） | 159.1.101.67（Chromium 报告 159.0.8154.113） | 隔离 HOME `Applications`（标准目录扫描）→ 候选 `brave:631b35fd` | **valid**，publisher `KL8N8XSYF4`（Brave Software） | CDP | 全部 15 项 Supported（探测+真实表单/诊断/标签页） | ELIGIBLE（本机有 CFT 产品优先，真实 auto 选 CFT；确定性测试证明仅剩时自动选它） | VERIFIED（Desktop 添加/测试/移除 + Provider 任务） | real-browser.md / real-provider.md / evidence |
| Safari | 27.2 | Launch Services 系统默认 | valid（publisher 未设置/platform） | WebDriver 契约 | 观测通道 Unsupported（静态契约）；未启动 | 永不自动（opt-in） | NOT_TESTED（不修改用户 Remote Automation 设置） | discovery-macos.log |
| Firefox Developer Edition | 139.0 | Launch Services | valid，publisher `43AQ936H96` | Unknown（预置 Unsupported） | 不适用 | 不自动 | UNSUPPORTED/拒绝 | discovery-macos.log |
| ego lite | 0.6.5.39 | Launch Services 预置 Unsupported；手动添加覆盖 | valid，publisher `JGQLC6YQYJ` | CDP（通用探测） | 最终 Release 冷运行 10.86s：click/scroll 探测超 5s → Unverified，整体 Partial；同二进制热运行 2.04s：15 项全部 Supported（受环境影响，不宣称稳定全支持） | 不自动（预置保持 Unsupported，Skill 独立） | PARTIAL（冷运行；手动显式添加；未用于业务完成样本） | real-browser.md / evidence/cli/test-ego-partial.json |
| 损坏自定义 executable（fixture） | n/a | 手动 `[[browser.custom]]` | Unsigned | 启动前退出 | 无 | 不自动 | FAILED `[process_exited]` exit 7 | real-provider.md P09 |

## 说明

- 真实 Brave 的发现同时通过标准目录和候选模型；新增第三方兼容浏览器无需修改源码/枚举；Brave 预置仅提供显示名与协议提示，不新增 BrowserProduct 分支，实际验证走通用 CDP probe/Backend。
- macOS Chrome for Testing 与 Brave 的两个不同安装路径保留各自候选，指纹独立；不永久信任被替换程序。
