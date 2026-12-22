# 资源与性能实验

## 1. 方法

- 环境：macOS 27.2.1 arm64，Chrome for Testing 159.0.8154.112，隔离临时 Profile 于 `/tmp/r3a-exp/bench`，本地 fixture；无其他重型任务同时运行（release 构建已结束）。
- 原始测量（浏览器能力基准，非 CodeLeveler 生产封装）：`/tmp/r3a-exp/run_perf.py`，每场景 3 个独立样本；每个样本：Popen → 读到 `DevToolsActivePort`（launch_ms）→ 首页面 createTarget+attach → `/login` 首导航 → 5 次 DOM 遍历 eval 中位数 → 额外 tab / BrowserContext 创建（各自 create+nav）→ 可选第二独立实例 → 0.7s 后内存采样 → 优雅关闭 → 验证 0 残留。JSON 见 `evidence/performance.json`。
- 指标口径与限制（重要）：
  - **RSS 求和**（`ps rss`）与 **footprint 求和**（macOS `footprint -f bytes <pid>` 的 Footprint 字段逐进程相加）都会**重复计入进程间共享的内存/框架页**（Chrome 多进程大量 shared memory/二进制映射）；`footprint` 是每进程 phys_footprint，未必扣共享页。因此这些是**上界/相对比较**，不能解释为唯一物理内存占用；macOS compressed memory/swap 也未计入。不要用“简单累加 RSS”下绝对结论。
  - 进程数（`ps` pid/pgid 归属浏览器进程组）与启动耗时、Profile 磁盘占用（`du -sk`）为更可靠的相对指标。
  - 各场景同一 fixture/同一 Chrome 版本/同一 headless/headed flags；未在 Windows/Linux 测量。
  - **这是 raw 浏览器能力测量**，不是生产 Backend 首次验证开销（生产首次 navigate 还包含协议握手/能力探测，R2 实测首次导航 526–646ms；后续操作 1–23ms）；生产 App/Profile 新增的同步锁/配置校验开销将主要出现在会话启动而非每页操作。
  - headed 样本会真实弹出窗口；3 样本均有 open/close，结果中 headed 启动稍慢、Profile 磁盘更大（偏好/扩展状态等）。

## 2. 汇总结果（各场景 3 样本中位数 / 列表）

| 场景 | 启动中位 ms | 首导航中位 ms | 新 Tab 中位 ms | 新 Context 中位 ms | 第二实例启动中位 ms | 进程数 | RSS 求和 MB（约） | footprint 求和 MB（约） | 关闭后 Profile 磁盘 KB | 关闭后残留进程 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Headless 单页 | 325.9 | 25.5 | — | — | — | 11 / 11 / 11 | ~1178 | 772.7–778.8（中位 ~775.9） | 2028–2032 | 0 / 0 / 0 |
| Headless 5 tabs | 331.1 | 23.2 | 39.4 | — | — | 15 / 15 / 15 | ~1578 | 870.0–870.2 | 2032–2052 | 0 |
| Headless 2 Contexts（各 1 页） | 326.6 | 26.9 | — | 2.27 | — | 15 / 15 / 15 | ~1583 | 918.6–927.0（中位 ~922.3） | 2028–2032 | 0 |
| Headless 2 独立实例 | 327.0 | 24.3 | — | — | 346.2 | 11+11=22 | ~2341 | 单实例样本0 814+606=1420；双实例总 ~1420MB sum | 2928–2992（两 profile 合计） | 0 |
| Headed 单页 | 436.5 | 42.6 | — | — | — | 10–11（中位 11） | ~1220 | 826.2–858.7（中位 ~846.4） | 10220–10956 | 0 |
| Headed 5 tabs | 432.8 | 23.0 | 51.5 | — | — | 15 / 15 / 15 | ~1588 | 993.1–1005.1（中位 ~993.5） | 10236–10256 | 0 |
| Headed 2 Contexts | 429.8 | 22.7 | — | 2.28 | — | 15 / 15 / 15 | ~1619 | 1082.3–1114.5（中位 ~1082.8） | 10212–10228 | 0 |

（RSS/footprint 数值为多进程求和，含共享重复计；原始逐样本值见 `evidence/performance.json`。）

## 3. 解读与架构含义

1. **启动成本**：Headless 新实例约 **0.33s**（raw），独立第二实例额外约 **0.35s**（启动），一次性/每活跃 BrowserSession。Headed 比 Headless 约 **+0.1s**（~0.43s），首导航 headed 42ms vs headless 23–27ms（窗口/渲染初始化）；5 tabs/contexts 导航约 23–27ms。
2. **Context 创建很便宜**（~2.3ms），但每个 Context 的页面仍需渲染进程（2 Context 15 进程 vs 基线 11；与额外 4 tabs 的 15 进程相同）；内存增量与多开页面同量级，**没有显著节省进程/内存**；最大差距是 2 独立实例 22 进程/额外 ~606–814MB footprint sum（重复计共享后上界）与单进程多 context 15 进程。E04 已证明 Context 不持久；因此为持久 Profile 或强故障隔离付一个实例的成本是必要的，而为节省进程采用 Context 需在真实生产重构时再测量是否有足够收益。
3. **磁盘**：Headless Profile 关闭后约 **2MB**（首登合成站）；Headed 约 **10MB**（更多偏好/组件状态）；与登录数据量/网站相关，实际长期使用会增长；2 独立实例约 ~3MB headless（两 profile）。Profile 存储成本低，不应为省磁盘共享 Profile。
4. **清理**：所有场景关闭后均 0 残留（RSS 采样后）；生产关闭竞态的 cookie 丢失不影响进程回收（E05/性能脚本均 0）。
5. **对推荐 D 的成本**：默认每活跃 Agent Session 一个 ephemeral 实例：冷启动 ~0.33s（raw；生产首次含验证 ~0.5–0.8s，见 R2）与每个活跃浏览器约 11 进程、共享计 footprint 上界 ~0.78GB（真实独占增量低于此，因共享页）；多 Agent 并行时按实际并发线性增加；持久 Profile 沿用同 Session 跨 Turn 复用实例（P01/P03 0 额外启动，仅首次 ~0.6s）；同 Profile 第二使用者不启动（拒绝 Busy）不额外耗资源。
6. **不因性能选择隔离不足的架构**：E04 的 Context 便宜不能支撑持久登录；失败/取消隔离、跨浏览器（Safari）与崩溃域是首选；0.3–0.4s 启动相对真实 Provider 请求/任务 wall（P01 turn 10s+，首次浏览器 start 已包含）不是主导成本。不为此建设复杂 Browser Pool/常驻 Browser Service（避免长期空闲进程与资源回收复杂度）；未来如有真实高频 ephemeral 并发证据，可在 D 框架内评估同进程 Context 作为 ephemeral-only 优化，不改变持久/所有权模型。
7. **Server Mode**：单进程共享一个 Browser 时无每 Session 启动成本，但共享 cookies/租约问题（Server-mode.md）；多租户 per-tenant home 成本按进程/Profile 分账，扩展性依赖外部部署，不引入集群池。

## 4. 未验证

- Windows/Linux 内存/启动/路径差异；macOS 真实物理内存独占（扣除共享页）需 `footprint`/VM 工具精确归因，本报告仅给上界与相对值；Apple Silicon 压缩内存影响；Chrome/Edge/Brave stable 与 WebDriver/Safari 成本；长期 Profile 磁盘增长/清理；是否有 GPU/软件渲染差异。任何“更省内存”的绝对结论均不成立，只用于方案相对成本判断。