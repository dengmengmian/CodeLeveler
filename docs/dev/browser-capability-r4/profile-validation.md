# Profile 生命周期、安全与清理（R4-B/H）

## 1. 模式/持久/临时/隔离

| 场景 | 最终候选结果 | 证据 |
| --- | --- | --- |
| 4 组合（Temporary/Persistent × Headless/Headed） | r3c 5/5；真实 flags `--headless=new` 与 headed 无 flag；shutdown cleanup；持久保留 / 临时删除 | `evidence/browser/real-r3c.log` |
| 持久 Cookie/LocalStorage/IndexedDB | 20 轮 logins + 10 轮 headed→headless + 10 轮 headless→headed 保留；T02/T03/T06 跨进程读取；Expired 仅清除指定 marker（acctA expA），Personal bizA 仍有效（T04 页面 LOGIN REQUIRED，T02 仍可读） | r3c、T02–T04、T06 |
| 双 Profile 账号隔离 | 10 并发轮 alice/bob；MA03 Personal/Business 并发两 Session `/orders` Cookie srvA/srvB 各正确；T03 同 Session A/B 比较 | r3c、MA03、T03 |
| 临时 Profile 清理 | r3c configured temporary profile cleanup；CLI open headless 后 data 保留/临时删除；资源测试 0 ephemeral；Soak 61min 0 ephemeral | r3c、CLI、resources、soak |
| Profile 配置/稳定身份 | CLI create/update（显示名/mode/agent-accessible，id 不变）；Desktop 创建/改名/默认/移除；`profiles.toml` 单权威；legacy in-place | CLI acceptance、Desktop env |
| 删除语义 | remove 保留磁盘 data/owner marker；delete-data 无 `--confirm` exit 2 且 data 保留；带确认删除 data 但配置保留；已移除 id 仍可 delete-data | CLI acceptance、Desktop env（二次确认/取消/确认） |
| 同 Profile 独占/跨进程 | CLI 第二进程 exit 75；Desktop 持锁 CLI exit 75 且 owner 浏览器 PID 存活；释放后可获取；MA06 Server 两 Session 第二者 ProfileBusy/not_sent、无浏览器页面请求、owner 存活；r3d SIGKILL 后锁释放可重新使用 | CLI、Desktop conflict、MA06、r3d |
| Legacy 原位 | 合成 `state/projects/-work-…` 在 list 显示 candidates；`enable-legacy --browser chrome` 创建 legacy 环境；原文件不变；移除配置不移动/不删原目录；Desktop 自动发现/显式启用 | CLI、Desktop env |
| Headed 打开/关闭 | CLI profiles open --headed 真实窗口/使用中状态/第二进程 busy/SIGINT 优雅退出 0 残留；Desktop UI headed open 真实窗口/关闭/状态 | CLI、Desktop env、Brave headed/headless |
| Profile 权限/路径安全 | 容器 0700、owner marker、拒绝 symlink/外部路径；环境 id 必须是 Host-issued 非路径；Server 不暴露 profile 路径；CLI/Desktop 无任意路径导入 | browser lib tests/profile-security、CLI path reject、MA06 error、Server leak scan |
| Brave Profile 绑定 | `profiles create --browser brave:c66c1b39` 成功；headless/headed 真实启动 Braque 路径/flag 正确、优雅关闭 0 残留；数据保留 | `evidence/browser/brave-provider-task.json` |
| 风险/限制 | FullAccess 下 command 可读 Profile 的 DevToolsActivePort（T10 观察）；临时 Profile 当前为真实 Chrome 隔离目录；不把 Profile 共享作为池化方案 | remaining-risks |

## 2. 删除/清理边界

- 仅删除受管理且标记匹配的环境数据；不删除未知/legacy/用户手选目录；删除前有确认（CLI `--confirm`、Desktop 二次确认）；删除配置与删除数据分离。
- 退出路径：CLI/Desktop/TUI/Server shutdown 优雅关闭并清理临时/ephemeral；崩溃/宿主 SIGKILL 由 Unix orphan guard + stale ephemeral 清理 + flock 释放；不杀无关进程（r3d unrelated sleep 存活、用户 Safari/ego 进程在 R4 全程未受影响）。
