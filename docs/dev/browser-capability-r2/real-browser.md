# R2 真实浏览器验收

环境：macOS arm64（Darwin 27.2.0），真实 OS Launch Services + 标准目录发现，真实浏览器二进制与进程，隔离 Profile。

## 1. R1 已知产品回归：Chrome for Testing 159.0.8154.112

`LEVELER_BROWSER_ACCEPTANCE=chrome cargo test -p leveler-browser --test acceptance -- --ignored --test-threads=1`：12/12 PASS（evidence/real-browser-acceptance.log），覆盖点击、表单、状态、取消复用、inspect console/page_errors/network、断开识别、localhost/公网、metadata guard、截图、进程清理、Tabs、首用验证探测与真实导航（R2 探测后行为未回归）。

## 2. 未预先枚举第三方浏览器：Brave Browser 159.1.101.67

- 获取：官方 Brave arm64 DMG（GitHub release latest），DMG CRC32 `hdiutil verify VALID`，SHA-256 `2e82fdbc9ffef6fc9d5cc47dc3b7e98dd7b7ad9be71b15a8575a5f16eccac1b9`；仅解压到 `/tmp/r2-brave-app` 与隔离 HOME 的 `Applications`，未安装到 `/Applications`、未修改系统默认浏览器。
- 身份：Bundle ID `com.brave.Browser`；代码签名 valid，TeamIdentifier `KL8N8XSYF4`（Brave Software, Inc.）；product=None（未新增 BrowserProduct）。
- 自动发现（隔离 HOME 标准目录）：CLI `browser list` 报告 `Brave Browser [brave:631b35fd] candidate protocol=cdp`，签名 valid、auto_eligible。当前主机同时存在 CFT（已知产品优先级），真实 auto 默认仍为 CFT；确定性测试证明仅剩 Brave 时 `automation_default` 选择它；用户配置候选 ID 或显式模型选择使用 Brave 验证成功。
- 通用验证：`leveler browser test brave:631b35fd` → VERIFIED cdp `Chrome/159.0.8154.113`，全部 15 项能力 supported；耗时约 4.4s（debug）。
- 真实业务：
  - 真实 Provider P03（配置 `[browser] default="brave:631b35fd"`）：原生工具 navigate/snapshot/fill/select/click 完成任务，页面 `submitted: ivy as admin`，服务端 POST 记录 `name=ivy&role=admin`，7 工具调用 0 错误，结束 0 Brave 进程（real-provider.md）。
  - 真实 Provider P04（默认 edge 缺失）：模型首次默认失败收到含 `Brave Browser (id brave:631b35fd, protocol cdp)` 的结构化错误，显式 `browser:"brave:631b35fd"` 选择并完成表单 `jia/admin`，不静默替换，0 残留。
  - 真实 Desktop 手动添加 `/tmp/r2-brave-app/Brave Browser.app` → 解析/保存 `[[browser.custom]]` → 测试连接真实隔离握手（valid 签名/协议/15 能力）→ 移除配置，浏览器应用保留（desktop-validation.md，截图）。
  - opt-in `tests/r2_real_browser.rs`（Brave）：验证事实/缓存命中/首次使用 `via_live_session=true`（无第二次启动）/真实页面异步更新/console warning/page error/失败网络/截图/新 Tab/陈旧 Ref/关闭；进程计数 0→0。
- 结论：没有为 Brave 新增固定 BrowserProduct 分支或专用 backend；通过统一 Candidate + 协议提示 + 通用 CDP probe/Backend 进入并使用。

## 3. ego lite 0.6.5.39（独立第三方预置 Unsupported -> 手动覆盖）

- 自动预置保持 Unsupported（ego-browser Skill/CUA 独立；不改 CUA Driver）；用户显式手动配置可覆盖为通用候选。
- CLI 手动配置 `custom-ego`：最终 Release 冷运行通用 CDP 探测 `Partial cdp Chrome/158.0.8127.89`（11.09s，`click`/`scroll` 超 5s 记为 Unverified，CLI 明确列出 unverified；`evidence/cli/test-ego-partial.json`）；同二进制之前一次热运行 2.04s 全部 15 项 Supported。探测耗时受环境影响，不宣称稳定全支持；未用于任何业务完成样本。
- 验证后用户原有 ego lite 进程保持（10 个）；测试新建进程 0 残留。

## 4. 其他真实发现

- Safari 27.2：Launch Services 系统默认，签名 valid；auto=false opt-in；未启动（Remote Automation 状态不可读/不得修改用户设置）→ SAFARI NOT_TESTED。
- Firefox Developer Edition 139.0：签名 valid publisher `43AQ936H96`；预置 Unsupported，协议 Unknown，不自动、不执行。
- 非浏览器 handler 过滤（iTerm/Downie/ima/cmop/Comux/DoubaoWork 等）保持。

## 5. 清理

- `/tmp/r2-brave-mount` 已卸载；Brave 仅保留临时测试目录供复验证据，验证结束后清理本轮副本与测试服务；未修改用户正式浏览器/默认浏览器/Profile。
