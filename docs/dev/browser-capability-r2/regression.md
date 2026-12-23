# R1 关键回归保护

| R1 关键项 | R2 结果 | 证据 |
| --- | --- | --- |
| 非可执行文件不可冒充 Browser 可用 | 保持（validate_executable，手动态同样校验） | 既有 `selection` 测试 + R2 手动测试 |
| 悬空 wrapper 不虚假成功 | 保持（PATH 候选状态/Unverified；不自动） | discovery-macos.log / selection tests |
| 启动失败快速返回 | 保持（真实 exit 7 < 2s；P09 10s 含模型调用） | cdp/webdriver R1A 测试 + P09 |
| 子进程不继承无关 Secret | 保持（browser_child_env 白名单未改） | `process::tests`、cdp/webdriver R1A 测试 |
| 失败启动/取消回收后代进程 | 保持 + R2 取消/测试/窗口关闭复验 | r2_selection 取消测试、Desktop 取消/窗口关闭、真实 Brave 0 进程 |
| Pending cancellation 清理 | 保持 | cdp R1A tests + r2_selection |
| 无关浏览器进程不被关闭 | 保持（killpg 只杀自建进程组；ego 用户进程 10 个保持） | cdp/webdriver R1A tests；ego 手工验证后计数仍 10 |
| 断开后 Session 状态准确 | 保持（status 检查 backend is_live；Live{identity,capabilities}） | session tests + CFT crash lifecycle |
| Full 模式审批为零 | 保持（工具未新增审批；既有测试通过） | `browser` tool tests |
| Auto/Restricted 审批证据不扩大 | 保持（metadata guard/network gate 未放宽） | `browser` tool tests |
| 默认缺失其他合法候选仍可用 | 保持 + 候选摘要含 ID；真实 P04 用 Brave 完成 | real-provider.md P04 |
| 显式产品不被静默替换 | 保持（解析错误/候选失败不 fallback） | session/discover tests + P04/P09 |
| 旧配置继续可用 | 保持（`default="chrome"/"edge"/"chromium"/"safari"` 校验/测试） | browser_r2_config tests |
| 三个核心 Browser 工具 | 保持（registry 仍 browser_tab/act/inspect；Schema 仅增加候选选择说明） | registry tests + provider tool list |
| 发现不启动无关进程 | 保持（真实 macOS 发现 5 次 0 进程；设置重扫 0 进程） | discovery-macos.log + R2 Desktop |
| 外部网页内容标记 | 保持（所有 browser 工具结果含 `[EXTERNAL DATA …]`） | 真实 provider 输出 |
| Desktop 发现列表未退化 | 保持（CFT/Safari/ego/Firefox + 过滤 + 折叠路径） | R1-B 与 R2 Desktop 脚本均 PASS |
| 真实 Chrome for Testing 能力回归 | 保持（12/12 opt-in acceptance 通过，含 R2 probe） | evidence/real-browser-acceptance.log |
| refs/generation 语义 | 保持（未改 session ref 校验） | session tests + acceptances |
| 已有 Session 归属不被破坏 | 保持（Live tabs/active/冲突检查未变；热配置/刷新不触碰） | session tests + R2 selection |
| 元数据导航守卫/安全例外 | 保持；仍不宣称完整网络出口隔离 | CFT acceptance metadata test |
