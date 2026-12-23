# R2 总报告

状态记录时间：2026-12-22（CST）。最终产品提交 `e2b6cba175f2f0e02976cf8e2d47870b1962e43e`（tree `2b1720dfb40dfc26d2ef4ce68aaa126cb494ca93`，含对本地最新 main `f1753ad0` 的非破坏性合并 `b2b5e367` 与集成收口），release 二进制 `1.0.30 (e2b6cba175f2)`，SHA-256 `3acfae485ebca6f9665073966201277f8c89a5dbdb866db4786838d521ff428e`；最终 main 集成/清理见 `integration.md`。

## 结论

R2 在 macOS 真实开发机上完成工程实施与真实验收，并在最终干净候选上重跑全部验收。整体工程状态为 **PARTIAL**（Windows Authenticode 与 Windows/Linux 实机未闭环），macOS 产品验证 **PASS**，不具备 Release 资格（未执行 R3/R4，未 push/tag/release，未替换安装版）。

- 保留 R1-A/R1-B 能力并从 `9e44d328` 基线演进；未新增 Browser Runtime/Registry/Router/权限系统/数据库，仍为 3 个 Browser 工具。
- 未预先枚举的 Chromium 兼容浏览器（真实 Brave 159.1.101.67）通过开放候选、身份签名与通用 CDP 验证进入并使用原生 Browser 工具；未新增固定 BrowserProduct 分支，未使用 Mock 或伪装。
- 身份信任（macOS Security.framework 代码签名/Team ID/Bundle ID/来源）与自动选择资格、协议验证、运行权限保持边界；同名/伪造签名/替换程序不自动信任或沿用旧验证。
- 真实按需验证、能力协商、部分能力 Unverified→Partial/Unsupported、验证缓存/身份失效/并发单飞/迟到结果保护、测试连接取消与资源清理均通过真实进程与 Electron/Desktop 验收。
- 高级手动添加（Desktop 文件/应用选择入口/配置）、设置默认、热生效、移除配置、CLI 同源诊断与中英文设置文案完成；真实 Brave 手动添加→测试连接→移除应用保留。
- 真实 Provider `taotoken/glm-5.3-taotoken` 完成零配置 CFT 表单、真实 Brave 第三方、默认缺失+显式候选、页面错误/网络诊断、多 Tab、启动失败、取消恢复、Skill 共存样本；False Completion 真实计数 0。
- R1 关键回归保持（12/12 真实 CFT acceptance、三个工具、refs/generation、权限/隔离/清理/Discover 列表）。
- 性能：发现扫描修复前约 468ms（非浏览器 URL Handler 签名校验），修复后最终统一候选 cold 86.75ms / hot median 76.46ms；CLI 启动 8.95ms；Browser schema loaded 904 tokens（+18）；无每请求/每工具扫描。
- 本地最新 main 已并行推进（Mindspace R0–R2+ 与 prompt-cache 提交 `f1753ad0`）；R2 通过非破坏性 merge `b2b5e367` 集成，保留全部并行成果；为通过统一 workspace gate，仅对两个合并文件做 rustfmt 并以当前存活进程修复 Mindspace scope-lease 测试夹具（`e2b6cba1`），不改其产品行为。

## 实现摘要

| 能力 | 实现 |
| --- | --- |
| 开放候选 | `product: Option<BrowserProduct>` + 协议提示（预设/Chromium framework/引擎布局文件）+ 手动 `CustomBrowser` 同管线 |
| 身份 | macOS static code signature (Security.framework FFI)、Bundle/Team/预设 Team 匹配、ad-hoc 规则；Linux 系统所有权/可写性；Windows 保守来源（Authenticode 未实现，披露） |
| 选择 | 显式候选 ID/产品 > 热配置默认 > 运行中 Live > OS 默认/产品顺序/通用 auto-eligible；冲突结构化，不静默替换 |
| 验证 | 首次真实使用在 Live Backend 探测（复用启动）；测试连接隔离临时 Profile；可选能力 5s 超时；类型化失败分类；取消清理；Partial 覆盖 Unverified/Unsupported |
| 能力 | CDP 逐域协商/部分支持；WebDriver 观测 Unsupported；Session 操作前门控；15 项能力事实 |
| 缓存/刷新 | 进程内指纹缓存/单飞/attempt 防迟到；刷新/使用前指纹校验失效；发现/验证/Session 三态分离；发现扫描移除已知非浏览器签名开销 |
| 配置 | `[browser].default` 兼容产品/自定义/候选 ID；`[[browser.custom]]` 绝对 executable；热应用；移除清默认保留应用 |
| Desktop | 发现列表/状态/技术详情/测试连接/取消/设为默认/添加/移除/重扫/空态/长文本/键盘/溢出/中英文；原生系统对话框未自动驱动 |
| CLI | `leveler browser list/rescan/test` 同源只读诊断/受控测试；不新增工具 |
| 工具 | `browser_tab` 选择参数接受候选 ID，拒绝路径；结果含真实浏览器身份；仍 `browser_tab/act/inspect` |

## 真实验收摘要

- 真实 CFT：12/12 acceptance（`evidence/real-browser-acceptance.log`）；零配置模型任务填表提交 POST 成功（服务端记录 ada/admin，P01）；真实诊断页读取 console warning/page error/网络失败（P07）；多 Tab（P08）；取消恢复（P10）；Skill 共存（P11）。
- 真实 Brave：隔离 HOME 自动发现 `brave:631b35fd`（valid KL8N8XSYF4）+ 通用 CDP 验证 15/15 + 首次使用单启动/cache reuse/`via_live_session=true` + 真实表单/诊断/标签页/进程清理（`evidence/real-browser-brave.log`）；Provider P03/P04 服务端记录 ivy/jia；Desktop 手动添加/测试/移除。
- 真实 Desktop：R2、R1-B、window-close 脚本在最终 release 上 PASS；截图与日志在 `evidence/`。
- 真实 CLI：`leveler browser list/rescan/test` 真实 release 结果；CFT/Brave verified，ego lite 冷运行 Partial（click/scroll unverified，热运行 15/15），见 `evidence/cli/*`。
- 真实性能：见 `performance.md` 与 `evidence/performance.json`。

## 限制与未闭环

- Windows / Linux 实机未验证（DEFERRED）；交叉 check 因缺 `aarch64-linux-gnu-gcc` / Windows C 头文件失败；Windows Authenticode 发布者校验未实现（保守 Unknown，不伪造签名）。
- Safari 未实机（NOT_TESTED，P06 未执行）：不修改用户 Remote Automation 设置；WebDriver 能力契约/缺失观测通道由确定性测试覆盖。
- 零配置自动选择第三方（Brave）在无已知产品候选的机器会生效（确定性测试证明）；本机同时存在 CFT，按顺序自动选 CFT，第三方通过配置候选 ID/显式选择真实验证（P03/P04）。
- 原生系统文件对话框未自动驱动；通过正式 IPC 路径链路验证解析/保存/移除，手动系统对话框路径未截图验收。
- ego lite 自动预置保持 Unsupported（Skill/CUA 独立）；手动覆盖冷运行验证为 Partial（click/scroll 探测超时未验证），热运行 15/15；未用于业务完成样本。
- R3 保留：多 Session 独立浏览器所有权、持久化 Profile 管理、同 Session 恢复后 Browser capability 激活状态、外部已有浏览器接管等未实现；本轮未修改恢复激活逻辑，未进一步恶化。
- 未 push/tag/release；未替换 `/opt/homebrew/bin/leveler`（安装版 `1.0.30 (712a3e40b852)` 保持不变）。