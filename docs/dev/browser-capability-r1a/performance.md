# R1-A 性能与开销对比

机器：本机 macOS arm64（Darwin 27.2.0）；cargo/rustc 1.90.0；同一临时 fixture server / Chrome for Testing 159.0.8154.112。Baseline = `c78171b7` release（sha `63826006...`），Candidate = `27fca3fb` release（sha `96c19e6f...`）。原始数值见 `evidence/performance.json`。

## 确定性测量（重复样本）

| 指标 | Baseline | Candidate | 样本/条件 |
| --- | --- | --- | --- |
| CLI 启动 (`leveler -V`) | median 8.62ms（min 7.93 / max 9.33） | median 8.71ms（min 7.63 / max 9.33） | n=20 每侧，同机同环境，warm bin；无显著差异（<0.1ms） |
| 设置/发现扫描冷启动 (DesktopBridge 首次 `browser_settings`) | 8.62ms | 8.53ms | 各 n=1 冷 bridge（包含进程启动）；4 products |
| 设置/发现扫描热请求 | median 0.36ms（0.32–0.44） | median 0.34ms（0.32–0.50） | 每侧同一进程 20 次重复请求；无额外浏览器进程 |
| 设置扫描产生额外进程 | 0 | 0 | 扫描前后 Chrome/safaridriver count 0 → 0 |
| 失效 wrapper 启动失败耗时 | 30,035ms（最终 baseline E 工具耗时）；R0 Run 2 独立样本 30.014s | provider 工具 572ms；20 次确定性 probe：median 230.28ms（min 227.97 / max 551.46） | 同一 broken wrapper exit 127；baseline 仅 2 个真实样本（历史 30s 超时机制）；candidate n=21；数量级改善 |
| 正常 CFT 首次导航（全新 profile） | provider 工具样本 970ms (n=1) | provider 工具样本 556ms (n=1)；10 次 probe：median 525.32ms（min 475.52 / max 597.97） | baseline 为单样本，不作为统计优势声明；probe 是新 profile 的完整 launch+attach+navigate（n=10） |
| Browser Session 复用 | 既有单进程复用 | A 显式 6 次 browser 工具调用复用 1 个 Chrome 进程；取消后库层 session 约 20ms 可复用 | 验收/Provider 证据 |
| Browser 工具数量/Schema | 3 个工具（tabs/act/inspect），schema 形状基本一致（仅字段说明修订） | 3 个工具；`estimate_tool_definitions` = 885 tokens | Candidate 实测；未增加工具 |
| 业务完成率 / False Completion | baseline A 1/1、E 报错准确 | A–F 全部完成/取消准确，False Completion 0 | 见 real-provider.md |
| 资源残留 | baseline 30s 失败后无后代（旧代码有泄漏缺陷历史） | 所有最终运行后 Chrome/safaridriver 0 残留 | ps + 临时 profile marker |

## 真实 Provider 指标（单样本，行为证据）

| 任务 | Requests / Tokens (in/cached/out/reason) | Wall | BCT | SCT | Closeout |
| --- | --- | --- | --- | --- | --- |
| A 自然（candidate） | 7 / 55,845/48,320/229/22 | 11.33s | 9.30s | 10.89s | 1.59s |
| A 显式 baseline | 7 / 56,059/49,216/273/27 | 12.37s | 10.11s | 12.20s | 2.10s |
| A 显式 candidate | 7 / 56,764/51,200/379/61 | 11.86s | 9.72s | 11.55s | 1.83s |
| B candidate | 4 / 33,966/30,272/367/56 | 10.41s | 6.63s | 10.11s | 3.48s |
| C candidate | 3 / 26,757/23,808/351/80 | 9.00s | 5.24s | 8.70s | 3.46s |
| D candidate | 7 / 56,619/53,376/509/78 | 13.86s | 10.23s | 13.59s | 3.36s |
| E baseline | 2 / 19,533/15,168/237/109 | 51.50s | 48.87s | 51.38s | 2.51s |
| E candidate | 2 / 19,631/16,512/319/115 | 6.39s | 3.42s | 6.18s | 2.76s |
| F 取消 candidate | SIGINT | 5.04s | — | — | — |
| F 恢复 candidate | 3 / 26,772/24,320/205/83 | 7.03s | 5.32s | 6.73s | 1.41s |

说明：BCT/SCT/Closeout 按持久 session events 时间计算（turn_started → 最后一次业务工具完成 → delivery_committed）；真实模型随机性使单样本仅用于行为/明显回归观察，不证明普遍性能提升。未观察到 CLI/发现/设置/工具数量/Token 轮数/业务完成率回归。