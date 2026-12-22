# 性能与资源对比

环境：macOS arm64，Chrome for Testing 159.0.8154.112；最终 release 二进制 `1.0.30 (4f190e137aca)` SHA-256 `a629b4da…`；隔离临时 home/Profile；合成 127.0.0.1 站点。数据：`evidence/performance/performance.json`、`performance-agent.json`、`performance-profile-disk.json`、`evidence/real-browser/r3b0-r2.log`、`evidence/provider-summary.json`。

## 1. 基线、启动与 Profile

| 测量 | 样本数 | 结果（median / 范围） | 口径 |
| --- | --- | --- | --- |
| 无 Browser 普通 CLI 启动 `--version` | 10 | **8.60 ms**（8.41–9.33） | 进程端到端 wall |
| 无 Browser 普通 Agent 任务（真实 Provider，回答 OK） | 3 | **1.933 s** wall（1.816–2.570）；1 request；5,837 input / 0 tool / **0 browser launch** | CLI 进程 wall；隔离配置 |
| Browser 自动发现 `browser list --json` | 5 | **174.87 ms**（170.67–190.53） | CLI 进程 wall（含启动） |
| 进程内发现（R3-B0 probe） | 3 | **79.10 ms** | Browser API 内部（每次 probe 重新发现） |
| 持久 Profile 创建（CLI） | 3 | **97.17 ms**（96.73–107.13） | 含进程启动/配置写入 |
| 持久 Profile Headless 打开+关闭（CLI） | 5 | **604.83 ms**（598.87–624.03） | 含 CLI/运行时启动、真实启动、验证、优雅关闭 |
| 临时 Profile 创建（CLI） | 3 | **102.02 ms**（99.21–104.06） | 同口径 |
| 临时 Profile Headless 打开+关闭（CLI） | 3 | **673.11 ms**（665.34–696.35）；关闭后 data = 0 bytes | 证明临时数据清理 |
| 首次导航（Browser API，含 launch+协议验证；R3-B0 probe） | 3 | **559.75 ms**（551.47–560.23） | 进程内 |
| 后续 snapshot（同实例复用；probe） | 15 | **0.862 ms**（0.659–3.510） | 进程内，无新启动 |
| Profile 冲突检测（probe） | 3 | **81.34 ms**（80.09–82.76） | 进程内 |
| `window.open` 点击（probe） | 3 | **22.81 ms**（16.79–28.53）；完整 20 轮 max 34ms | 进程内 |
| 正常关闭（20 轮 Cookie 测试） | 20 | **平均 60.5 ms，最大 73 ms** | Browser API 关闭 |
| 正常关闭（性能 probe 单实例） | 3 | **161.27 ms**（148.81–184.86） | 含进程组 reap |

历史 R3-B0 参考：Headless 启动 ~330ms、Headed ~430ms、First navigate probe 534ms、schema 904；本轮 Browser 启动/导航同量级（首次导航 560ms），CLI end-to-end 包含 Runtime 启动，不能直接与进程内阈值横比。

## 2. 多实例、进程与内存（macOS `ps rss` 口径）

| 同时打开的 Headed Persistent 实例 | ready（首进程可观察到） | main 进程数 | Chrome 总进程数 | RSS 合计* | main RSS | 并发关闭 | 残留 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1（3 样本） | **187.73 ms**（185.43–188.49） | 1 | 8–9 | 921–955 MB | 226–228 MB | **60.51 ms**（48.66–60.79） | 0 |
| 2（1 样本） | **190.91 ms** | 2 | 20 | 2,159.8 MB | 455.5 MB | **108.31 ms** | 0 |
| 3（1 样本） | **200.16 ms** | 3 | 28 | 3,129.2 MB | 678.9 MB | **134.26 ms** | 0 |

\* RSS 为各进程 RSS 简单求和，共享页/共享内存可能被重复计数，仅用于趋势对比；不是物理内存独占值。多实例近线性增加进程/内存；并发关闭按实例数增长但均 <135ms，全部清理无残留。

单实例多 Tab（P15）：1 次 main launch、峰值 13 个 Chrome 进程（多 Tab+popup）；无额外 main 进程。长任务 P20：5 步多页面导航/填表/账户设置任务期间 **1 次 main launch**，0 残留。

## 3. 磁盘增长

| 场景 | 观测 |
| --- | --- |
| 新建持久 Profile（仅 marker/config） | 97 bytes |
| 合成登录一次 + 关闭（Persistent） | **2,795,305 bytes**（~2.67 MB） |
| 新进程复用读取 `/who` + 关闭 | 2,872,501 bytes（+~75 KB，仍 ~2.74 MB） |
| 20 次 Headless 打开/关闭（已初始化 Profile） | cycle 1: 22,815,414 B；cycle 5: 22,873,634 B；cycle 10: 22,952,847 B；cycle 20: 23,027,488 B（~+0.21 MB / 19 cycles） |
| 3 次 Headed 打开/关闭（新 Profile） | 5.90 MB → 10.07 MB → 14.30 MB（Chrome 自行写入缓存/配置；不删除/不伪造） |
| 临时 Profile 关闭后 | data 目录删除（0 bytes） |
| 关闭后浏览器进程 | 所有测试 0 残留 |

说明：Profile 内容由真实浏览器管理（Cookie/DB/cache）；本轮不裁剪、不复制、不从 Cookie DB 伪造登录。

## 4. Schema Token 与 Token 效率

- 默认工具面：10 tools，`schema_tokens=2996`（初始请求）。
- 启用 Browser 后：13 tools（+`browser_tab`/`browser_act`/`browser_inspect`），`schema_tokens=4001`，**`loaded_schema_tokens=1005`**（说明：新增 `environment` 参数与结果语义描述后，Browser 三工具由 R3-B0 的 904 增至 1005，**+101 tokens / +11.2%**；相对默认工具增量为 +1005）。
- 真实 Provider 任务效率（详见 [real-provider.md](real-provider.md)）：P01 7 requests / in 49,897（cached 40,960, fresh 8,937）/ out 194 / wall 12.28s（BCT 9.596 / closeout 2.686）；P15 18 tools / 19 requests / wall 35.89s；P20 长任务 20 tools / 21 requests / wall 33.14s，单次浏览器启动；无 Browser Agent 基线 1 request / wall 1.933s。
- 工具调用开销：Browser 复用时的真实 tool 调用无重新启动；新增 schema 与 `environment` 选参未引入模型侧强制流程或每轮重复环境注入；P03 观察到模型尝试把 `environment` 传给 `browser_act` 的契约摩擦（1 次/任务，schema 明确拒绝并纠正；P20 本次无摩擦），属于可优化描述项，不静默忽略参数。
- 未使用 Mock Provider 数据冒充真实 Provider；成本/延迟以真实样本记录，非统计显著性结论。
