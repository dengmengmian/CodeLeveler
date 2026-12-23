# 性能总结

最终候选：`1.0.30 (f564963bb263)` / `82c71f…`。详见 [discovery-performance.md](discovery-performance.md)、[resource-usage.md](resource-usage.md)、[soak-test.md](soak-test.md)、`evidence/perf/`、`evidence/resources/`。

| 项 | 最终候选 | 备注 |
| --- | --- | --- |
| 无 Browser CLI `--version` | 8.51 ms 中位（10 样本，7.59–9.84） | 进程端到端 |
| Browser `browser list --json` | 97.26 ms 中位（25 样本，95.67–107.16；p95 102.82） | 旧 R3 174.87ms → −44.4%；0 额外浏览器进程 |
| `browser rescan --json` | 97.24 ms 中位（25，95.10–108.78） | 单次显式 OS 重扫 |
| 进程内发现 20 样本 | 75.67 ms 中位（p95 78.85）；OS 输入 76.24ms；分类 0.49ms | Safari/Firefox/ego 身份/签名 ~72.6ms |
| 冷首轮发现 | system 103ms；首 classify/identity 527ms | 冷初始化；后续热 76ms |
| Profile 持久 Headless 开/关 | 612.86 ms 中位（5，572.82–632.53） | CLI 端到端，真实启动/验证/关闭 |
| Profile 临时 Headless 开/关 | 633.53 ms 中位（3，617.54–639.26） | 临时数据关闭清理 |
| 无 Browser 普通 Agent 任务 | 2,075.78 ms 中位（3 样本；4.41/1.91/2.08s）；0 launch | 真实 Provider；1 token 请求成本随网络波动 |
| 1/2/3 Headless 实例 ready | 649 / 814 / 903 ms | 并发启动；进程 11/22/33 |
| Heeded 1 实例 ready | 877 ms | 非 headless flag；11 进程 |
| 多 Tab（6 tabs） | 16 进程；main footprint 72MB | 1 main |
| 关闭 1/2/3 实例 | 180 / 168 / 204 ms | 0 进程/0 ephemeral |
| Browser 主进程物理 footprint（macOS） | 59–73 MB（资源样本）；RSS 口径 ~220–246MB | RSS 求和含共享页重复计费；footprint 为物理 footprint 近似 |
| 61 分钟 Soak | 见 soak-test.md | 906 cycles/0 errors/0 failed；活跃进程 14–27、0 残留（首轮 975 cycles 为夹具诊断） |
| Schema tokens | 初始 2996；Browser 增量 1005→1119（+114） | 工具描述澄清成本；真实摩擦 0 |

说明：不同时间/网络的真实 Provider wall 存在波动（例如同一任务不同样本 10–30s）；不对模型 token 或延迟做超出样本的统计显著性宣称，不强制压缩上下文或降低推理。
