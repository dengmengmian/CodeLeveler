# R1-B 性能与开销对比

同机 macOS arm64（Darwin 27.2.0）；R1-A 参考来自 `27fca3fb` release 的 `docs/dev/browser-capability-r1a/evidence/performance.json`；R1-B 候选为 `0af443ad` release（SHA-256 `c796895a...e30`）。两阶段均测同机同环境，warm 二进制；原始数值见 `evidence/performance.json`。

## 字段与测量

| 指标 | R1-A（参考） | R1-B（候选） | 变化/解释 |
| --- | --- | --- | --- |
| CLI 启动 (`leveler -V`) | median 8.71ms（n=20） | median 9.55ms（n=20；8.33–10.19） | +0.84ms，无明显回归 |
| 设置/发现扫描冷启动（DesktopBridge 首次） | 8.53ms | 16.61ms | +8.08ms：包含 macOS Launch Services/Info.plist 真实只读读取与标准目录检查；一次性冷请求 |
| 设置/发现热扫描（同一 bridge 进程重复） | median 0.34ms（n=20；4 options） | median 2.30ms（n=20；1.96–2.84；5 discovered） | +1.96ms/次，仍为毫秒级；Open 设置/显式重扫才发生，不在每次模型/工具调用重复 |
| 扫描额外进程 | 0 | 0 | 不启动浏览器/不 spawn 外部工具 |
| Browser 工具数量 | 3 | 3 | 未增加 |
| Browser schema 开销 | 885 tokens（estimate） | 启用后 loaded_schema_tokens 886（初始 surface 2996 → 启用后 3882） | 基本不变 |
| 正常首次浏览器导航 | provider 样本 556ms；probe median 525.32ms（n=10） | 零配置 E2E navigate 484ms（n=1） | 同机制启动+导航；非统计证明 |
| 取消/关闭/资源残留 | R1-A 真实验收 0 残留 | Browser/Desktop/Provider 均 0 Chrome/safarifdriver 残留 | 未回归 |
| 业务完成率 / False Completion | R1-A A–F 通过 | 零配置 E2E + 默认失败任务通过；False Completion 0 | 行为证据 |

## 真实 Provider 指标（最终 release，单样本）

| 任务 | Tools/Errors | Requests / Tokens (in/cached/out/reason) | Wall | BCT | SCT | Closeout |
| --- | --- | --- | --- | --- | --- | --- |
| 零配置 POST 表单 | 7 calls / 0 err | 7 / 56,757 / 53,658 / 418 / 104 | 15.97s | 12.94s | 15.61s | 2.67s |
| 默认失败 + 显式 chrome | 8 calls / 1 expected error | 8 / 67,216 / 61,572 / 905 / 340 | 20.05s | 17.17s | 19.68s | 2.51s |

- 默认失败调用 23ms 返回结构化错误；显式 chrome 首次导航 543ms；后续工具 2–10ms。
- 无重复调用/无效重试；真实模型存在随机性，单样本不用于证明普遍性能提升。
- 发现/设置/启动均不扫描全盘、不启动所有浏览器、不发起网络请求、不启后台服务；Browser 发现快照每 turn compose 刷新一次（失败时重试刷新一次），不是高频轮询。

## 评估

- R1-B 相比 R1-A 多出的 ~2ms 热扫描来源是真实 OS 元数据读取（预加载/LaunchServices/Info.plist/标准目录）与开放候选模型投影；在设置打开/重扫路径可接受，未在每个模型调用或工具调用上重复执行。
- 没有观察到 CLI 启动、Browser 工具数量、schema 开销、首次浏览器导航、业务完成率或资源残留的明显回归。
- 真实 Provider 输出与 R1-A 任务不可直接配对（任务语义不同：R1-B 为真实 POST 服务端验证与默认失败恢复）；仅作行为/开销观察。