# 回归覆盖（R1/R2/R3 真实与确定性）

最终候选构建/源码一致性：真实 Rust 套件在 `2a7f2dee` 源码上运行，从该提交到最终 `f564963b` `capabilities/leveler-browser` 与 browser 工具源码无变更（仅 CLI 语法整理与测试/脚本更新）；最终源码上重跑 workspace 确定性门禁/CLI/TUI/Desktop/Provider/Brave/资源/性能。日志：`evidence/browser/real-*.log`、`evidence/final-gates/`。

| 套件 | 范围 | 结果（最终 R4 重跑） |
| --- | --- | --- |
| `acceptance`（CFT opt-in） | 点击/表单/状态导航/取消不结束会话/inspect console+pageerror+network/杀浏览器断开/localhost/metadata guard 点击与重定向/screenshot/shutdown 0 残留/tabs/public internet | **12/12 PASS**（11.73s） |
| `r3b0_real_browser`（CFT） | 20 轮优雅关闭持久数据/开放候选 CDP 路径/性能 probe/popup ownership 跨 Session/同 Profile 冲突保留 owner/已退出 shutdown 有界/snapshot 失败并发/导航/20 窗口 popup 观测/obs | **8/8 PASS**（46.78s） |
| `r3b_multi_instance`（CFT） | 并发首调每 scope 单实例/崩溃隔离旧 ref 失效/默认每 session ephemeral 复用/父子兄弟隔离/persistent 独占 child 不可选/unused 无 profile/进程 | **6/6 PASS**（9.14s） |
| `r3c_profiles_modes`（CFT） | configured temporary 清理/4 模式真实 flags/手动打开生命周期与版本守卫/20 轮 Cookie+10+10 模式切换/双 Profile 10 轮并发 | **5/5 PASS**（90.89s） |
| `r3d_recovery`（CFT） | 子进程 helper/跨进程 profile lock SIGKILL 释放/宿主崩溃 orphan guard 且 unrelated 存活/Session env 选择持久化与重校验 | **5/5 PASS**（7.05s） |
| `r3d_side_effect_integrity`（tools） | 取消前 not_sent/派发后 unknown/无自动重放真实计数 | **1/1 PASS**（1.97s） |
| `r2_real_browser`（Brave 便携） | 开放候选 probe/retest cache/首次真实使用 cache reuse `via_live_session=true`/页面异步/console/pageerror/network/screenshot/tab/stale ref/close/进程清理 | **1/1 PASS**（3.30s；15 caps 全 supported，版本 Chrome/159.0.8154.113） |
| R1/R2/R3 确定性 | discovery_macos（真实只读 OS）、r2_discovery/r2_selection、browser tools 单测（12）、browser lib 113、verify/webdriver/selection 等 | 均纳入 workspace tests/clippy gate；`discovery_macos` 真实 1/1；新 Red→Green tests（discovery same config、desc clarity）通过 |
| Desktop | `r3-browser-environments` / `r3-browser-conflict` 重跑 + `r4-browser-task` + `npm run build && npm test` | 全部 PASS（420/420） |
| CLI/TUI | CLI 13 步 / TUI 12 checks | 全部 PASS |
| Server | `leveler-server` workspace tests + R4 真实 Server 场景 | 全部 PASS（见 server-validation） |
| 性能回归 | Discovery 旧 174.87ms→新 97.26ms（−44.4%）；Profile open ~613ms（与 R3 605ms 同量级）；无浏览器 baseline 0 launch | 无性能回归；优化保留 |
| 已知非回归 | Safari/Windows/Linux 真机、外部网站认证、Server 多租户、FullAccess raw CDP 观察 | 平台/范围边界，见 remaining-risks |
