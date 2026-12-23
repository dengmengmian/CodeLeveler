# 资源占用、进程、FD、连接与磁盘测量

最终候选 `1.0.30 (f564963bb263)` / `82c71f…`；`tests/r4_resources.rs` release 真实 CFT 1/2/3 实例、Headed、多 Tab、父子、关闭/崩溃/持久 reopen；数据 `evidence/resources/resources.json`。**口径**：`browser_rss_sum` 为所有 Chrome/helper `ps rss` 简单求和（共享内存重复计费，仅趋势）；`browser_main_footprint` 是 macOS `footprint` 的 main 进程物理 footprint；FD/连接由 `lsof` 采样；host RSS 为测试宿主进程；本机无 PSS（macOS 不提供 Linux PSS 口径，使用 footprint 近似）。

| 场景 | main 进程 | Chrome 总进程 | 总 RSS 求和 (MB) | main RSS (MB) | main footprint (MB) | host FD | TCP (main) | root 磁盘 | 清理后 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 无 Browser 基线 | 0 | 0 | 0 | 0 | — | 12 | 0 | 0 | — |
| Headless 1 实例 | 1 | 11 | 1,163.0 | 215.0 | 64 | 18 | 2 | 1.6 MB | 0 进程 / 0 ephemeral / close 180ms |
| Headless 2 实例 | 2 | 22 | 2,325.0 | 430.2 | 64+64 | 20 | 4 | 3.2 MB | 0 / 0 / 168ms |
| Headless 3 实例 | 3 | 33 | 3,528.7 | 645.5 | 65+64+64 | 26 | 6 | 4.79 MB | 0 / 0 / 204ms |
| Headed 1 实例 | 1 | 11 | 1,260.7 | 238.6 | 73 | 16 | 2 | 5.79 MB | 0 / 0 / 148ms；`--headless=new` 未出现 |
| 多 Tab 6 | 1 | 16 | 1,583.6 | 223.2 | 72 | 18 | 2 | 1.62 MB | 0 / 0 |
| Parent + 2 children | 3 | 31 | 3,213.0 | 617.7 | 64+59+60 | 24 | 6 | 4.64 MB | 关闭 child A 后 2 mains/21 procs（2,187.6MB） |
| 崩溃隔离（kill A main） | 1 (B) | 10 | 1,051.5 | 202.5 | 60 | 21 | 2 | 3.17 MB | B 继续导航成功；A 清后 0 残留 |
| 持久 Profile 打开 | 1 | 11 | 1,164.4 | 215.1 | 65 | 16 | 2 | 1.6MB profile（142 files） | 关闭后 profile 保留 1.62MB（144 files），锁释放后可再次打开 |
| 持久 Profile 关后 | 0 | 0 | 0 | 0 | — | 12 | 0 | 1.6MB | 0 ephemeral / 可复用锁=yes |

观察：
- 1→2→3 实例进程/内存近线性增长（11/22/33 procs；main RSS 215→430→645MB；footprint 64MB/实例）；关闭随实例数略增（148–204ms），均无残留；无超线性泄漏。
- 多 Tab 6 在 1 main 内 16 进程，未新增 main；主进程物理 footprint 72MB。
- 父子独立实例隔离；关闭一个 child 只减少 1 个 main/10 进程（31→21）、协调清理；崩溃 A 不影响 B 继续操作（且后续 A 恢复测试在 Server MA07/T08 另证）。
- Host 进程 FD 稳态 12–26；TCP 连接每 main 2 条（本地调试/浏览器服务）；无未关闭连接；关闭后回到基线。无 `pending/profiles` 残留：ephemeral 0、ephemeral closed 0、persistent 保留、锁可重入。
- 磁盘：单个已用 Profile 约 1.6MB（首页/简单页面）；Chrome 自身会写 cache/配置，不做人工裁剪；临时/ephemeral 关闭删除为 0；磁盘增长在 Soak 中随实际缓存/页面加载变化（见 soak-test.md），无代码侧残留文件。
- Host SIGKILL 孤儿回收由 `r3d_recovery` 真实测试覆盖（unrelated sleep 存活、浏览器进程组回收、stale ephemeral 清理、flock 释放）；Server SIGKILL 场景实测浏览器清理、重启后可用（`server-scenarios.json`）；资源测试端到端 0 残留。
