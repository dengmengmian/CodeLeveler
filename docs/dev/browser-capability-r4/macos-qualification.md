# macOS 真实产品验收

环境：macOS 27.2.1 arm64（Apple M4 Max），真实 LaunchServices / 文件系统 / Security.framework，Chrome for Testing 159.0.8154.112，Brave 159.1.101.68 便携副本；隔离 `LEVELER_HOME`/`HOME`/workspace/config；本地合成 HTTP 站（表单/页面 A/B/账号/过期登录/Shop/Draft/Upload/慢提交/状态）。所有最终数字来自最终候选 `1.0.30 (f564963bb263)` / `82c71f…`，除非明确标注为源码级回归套件（其 Browser crate 与最终提交一致）。

| 维度 | 结果 | 关键事实/证据 |
| --- | --- | --- |
| 发现/身份/信任/Zero-config | PASS | `browser list --json` 有效默认 Chrome CFT；发现 6 候选（2 CFT/Safari/Chromium PATH/ego/Firefox）；签名/Team/注册信任分层；CLI list 20 样本中位 97.26ms（旧 174.87）；不启动浏览器 |
| 手动/配置/开放候选 | PASS | CLI create/update/default/legacy 13 步全 PASS；Desktop 创建/编辑/默认/删除/legacy 全 PASS；Brave 便携候选 discovery/verify/provider/profile 全 PASS |
| 协议/能力协商 | PASS | CFT 15/15；Brave 15/15；Safari WebDriver 契约静态测试；不支持能力明确 Unsupported/拒绝 |
| 真实页面操作 | PASS | `acceptance` 12/12、`r3b0` 8/8、`r3b_multi` 6/6、`r3c` 5/5、`r3d_recovery` 5/5、side-effect 1/1；Provider 任务填充/选择/按键/滚动/截图/console/page_errors/network/多 Tab/popup/new_tab/stale ref |
| 模式/Profile/换模式 | PASS | Headed/Headless 4 组合、20+10+10 轮持久 Cookie/LS/IDB、双 Profile 10 并发轮；R4 Desktop/CLI/TUI/Server/Brave 对应模式/清理 |
| 多 Agent | PASS | MA01–MA10 全通过（见 multi-agent）；独立 profile/instance/scope；2/3 进程树记录与 0 残留 |
| 真实 Provider | PASS | GLM 主 Provider 业务/多 Agent/取消/恢复/TUI/Desktop/Server；DeepSeek 4/4（2 env+Shop+多 Agent）；False Completion 0 |
| Desktop | PASS | 真实 Electron + DesktopBridge + 最终候选 runtime；环境管理/冲突/真实 Provider 任务(Brave 前 CFT)/浏览器退出恢复/任务中关闭 UI 确认后后台继续/重开/截图 |
| CLI | PASS | 13 步 CLI 验收全 PASS；列表/重扫/创建/更新/默认/临时模式/Headless/Headed/冲突 exit75/移除/删除确认/legacy/错误码/清理 |
| TUI | PASS | 真实 PTY 真实 Provider 12/12：Env login/who、长文本+窄窗、工具错误 truthful、Esc 队列晋升、不重复提交、/new、/sessions 视图、旧 session resume、退出清理 |
| Server | PASS | 隔离 home/token；两个 Session 隔离；capabilities；Profile 冲突；T08 浏览器故障恢复；MA03/07/09/10；正常 SIGTERM drain（空闲）exit0；SIGKILL 主机→orphan guard 清浏览器、重启可用；无 home/profile/token 泄露；单租户 |
| Safari | NOT_TESTED（真实执行） | 保留 opt-in/明确错误契约；未动用户设置/进程 |
| Linux/Windows | DEFERRED / DEFERRED_BY_USER_DECISION | 不阻塞 macOS；分别见 linux/windows 文档 |
| 性能/资源/稳定性 | PASS（macOS） | 见 discovery-performance/performance/resource/soak；61 分钟干净 Soak 906 cycles/0 错误/0 残留/server saves 981 精确一致（见 soak-test） |
| 回归/门禁 | PASS（macOS范围） | Rust 真实/确定性回归 + workspace tests/clippy/check/fmt/arch/Desktop npm；细节 final-gates |

边界：未测试真实外部网站登录/MFA/CAPTCHA（out of scope，避免真实账号/凭据）；Server 多租户不支持；FullAccess 下 raw CDP 端口可被 command 访问（T10 观察，见 remaining-risks）；Safari/Windows/Linux 如上。
