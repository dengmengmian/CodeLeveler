# 有限真实 Soak（真实浏览器 + 受控本地页面）

> 最终数据来自 clean 61 分钟 Soak（`evidence/soak/clean61-summary.json`、`clean61-cycles.jsonl`、`clean61-series.jsonl`、`clean61-stdout.log`、`clean61-analysis.json`）；首轮 65 分钟仅作夹具诊断。

## 1. 方法

- 真实 CFT（Chrome for Testing 159.0.8154.112），最终候选同源 `leveler-browser` release 测试二进制；独立临时 root/HOME；本地 Python 受控 fixture 服务（`/form` 填表保存、`/page-b` 新 Tab、`/popup` 窗口弹出、`/obs-fail` console/pageerror/network、`/who` 持久 Profile 身份、慢/普通保存）。
- 每周期操作：Headless 主会话导航/填表/提交/snapshot 确认；每 4 周期新 Tab 打开→关闭并恢复主 Tab；每 6 周期 popup 打开→关闭并恢复主 Tab；每 8 周期 console/pageerror/network 观测；每 5 周期持久 Headless Profile `/who` Cookie/LS/IDB 检查；每 12 周期真实 Headed 持久 Profile 启动/填表保存/优雅关闭（随后进程基线回落）；每 25 周期独立 scope 浏览器 SIGKILL → 检测断开 → close_session 清理。没有 Browser Pool，不共享临时 Profile。
- 包装器独立每 10s 采样：host RSS/FDs、浏览器进程数/main 数/RSS 求和/TCP lsof 行/root profile 磁盘、服务器 saves/popups；结束时核对服务端计数与重复提交，清理并检查残留。Soak 包装器的 `footprint` 采样因解析未匹配未产出有效值，不用于结论；macOS footprint 以独立资源测试（`resource-usage.md`）为准。

## 2. 首轮诊断（重要发现：测试夹具缺陷，非产品泄漏）

首轮 65 分钟 Soak（975 cycles、0 业务/工具错误）暴露进程数从 ~25 单调增长到峰值 **430**。根因定位：测试脚本在关闭 extra tab/popup 后没有恢复原主 tab，active 丢失导致下周期又开新 main tab；关闭的新 tab 被销毁而旧 main tab 留在后台，累计 243 新 Tab + 162 popup = 405 个后台渲染进程（430 减去基线 25 精确吻合）；headed 清理检查还错误地按 `ephemeral-hd` 字符串而非实际进程基线判断。**不是产品 Browser 泄漏**；已按 TDD/最短修复原则修复测试夹具（记录 main_tab、关闭后 `select_tab_in` 恢复；headed 用进程基线差），修复后 122-cycle smoke 进程稳定 25–33、0 errors。首轮 root 磁盘约 420MB 与 clean 61min 的 375 MiB 一致，是长期存活浏览器 Profile 的 Chrome 自身缓存/历史（关闭后随 root 删除），与 tab 累积无关，不是产品残留泄漏。首轮输出仅保留为诊断记录，不作为最终结论。

## 3. 干净 61 分钟 Soak 结果

- 真实运行：wall 61.07 分钟（summary 统计 61.06 分钟 / 3663.59 s），开始 2026-12-23T02:21:55.614287+00:00，结束 2026-12-23T03:22:59.523113+00:00，退出码 0。
- 完整 cycles：`906`（ok `906` / failed `0`）；errors `0`；业务计数 main_saves `906`、popup `151`、inspect `113`、multi_tab `226`、persistent `182`、headed `75`、crash `36`；diagnostics maxima console/page_error/network = `100/113/7`。
- 服务端真值：`/admin/summary` 最终 saves `981` = main_saves `906` + headed_runs `75` = `981`（一致 = `True`）；popup_signals `151` = popup_ok `151`；requests `5246`；未观察到重复提交或缺失保存。
- 清理：leftover_processes `0`，ephemeral_left `0`，持久目录保留 `True`；driver 结束清理前额外残留 `0`，清理 directories `0`；主机没有长留浏览器进程。
- 样本：358 条 10s 监控采样；活跃采样浏览器进程范围 14–27（含启动首帧峰值 27；首采样 bootstrap 为 0），RSS 求和峰值 2,989 MB，host FD 峰值 22，live roots 最大 1，root 磁盘峰值 374.8 MiB。
- 循环耗时：cycle_ms_avg 314.58 ms，cycle_ms_max 11402.0 ms（周期业务操作耗时，不含 4s 间隔；max 11.4s 为 headed 与 crash 重合的异常周期）。

| 进度 | elapsed | Chrome 进程 | main 进程 | RSS 求和 MB | root 磁盘 MiB | host FD | TCP lsof 行 | 服务端 saves |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0% | 0.0 min | 0 | 0 | 0 | 0.0 | 11 | 0 | 0 |
| 25% | 15.2 min | 17 | 2 | 1,805 | 137.5 | 18 | 22 | 244 |
| 50% | 30.4 min | 18 | 2 | 1,922 | 217.9 | 18 | 24 | 490 |
| 75% | 45.6 min | 20 | 2 | 2,140 | 297.5 | 18 | 24 | 733 |
| 100% | 61.0 min | 19 | 2 | 2,065 | 374.8 | 18 | 24 | 981 |

趋势判定：
- 进程/内存无单调整泄漏；修复测试夹具恢复主 Tab 后，进程在基线附近周期波动（headed/crash 临时增高后回落）；结束 0 残留、0 ephemeral。
- 磁盘：测量为整个 live root（长期存活的 ephemeral Headless + 两个持久 Profile 的 Chrome cache/history 等）由 0 线性增长到 61min 的 374.8 MiB（393,043,787 bytes；736 files/279 dirs），约 6 MiB/min；结束关闭会话后 ephemeral=0、root 被删除释放，不是残留进程/文件泄漏；短生命周期资源测试中 ephemeral close 后目录为 0。长时间不关闭的会话会持有 Chrome 自身缓存，持久 Profile 也会保留其缓存，属浏览器正常行为，本轮不做人工裁剪。
- 服务端 saves 与 main_saves+headed_runs 精确一致（若不一致会在上文明示；不伪造一致）；无重复提交。
- 本 Soak 是有限受控本地页面（61 分钟、4s 周期、约 900 cycles），不等于真实开放网页长稳/数月运行；初轮 65min 测试夹具异常仍保留在 `docs/dev` 历史描述仅作诊断，不作为产品泄漏。最终脱敏证据：`evidence/soak/clean61-summary.json`、`clean61-cycles.jsonl`、`clean61-series.jsonl`、`clean61-stdout.log`、`clean61-analysis.json`。
