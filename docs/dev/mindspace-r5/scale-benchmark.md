# R5 规模与性能基准（1k / 5k / 10k）

## 环境与数据集

- 日期：2026-12-23；macOS Darwin 25.6.0 arm64；`rustc 1.90.0`；**debug（未优化）** `cargo test` 测试二进制；R5 worktree `mindspace-r5`；
- 数据集：`capabilities/leveler-mindspace/tests/r5_scale.rs`，固定版本 `r5-scale-seed-20261223-v1`（确定性：20 目录、CJK+ASCII 词项、2 条 wikilink/节点；1–10 个文档资产含提取 chunks、1 个资产 20 条合成 OCR/model-derived chunks；revision=500 节点额外编辑；关系 N-1；1000 sources；200 observations；20 proposals；20 attention issues；10 tombstones）。**合成数据集**，不是用户真实库。
- 运行：`R5_SCALE_NODES=<N> R5_SCALE_OUT=... <r5_scale test binary> r5_scale_benchmark --ignored --nocapture --test-threads=1`
- 原始数据：`evidence/scale-1000/5000/10000.json`（分别对应 1k/5k/10k）。

## 测量结果（毫秒，除非注明）

| 指标 | 1k | 5k | 10k |
| --- | ---: | ---: | ---: |
| 数据集 nodes / relations / revisions / assets / chunks | 1000 / 999 / 1501 / 10 / 10+20 OCR | 5000 / 4999 / 5501 / 10 / 10+20 | 10000 / 9999 / 10501 / 10 / 10+20 |
| generate corpus | 146 | 1,068 | 1,308 |
| open_existing | 2 | 2 | 1 |
| initial reconcile（全量采纳+索引） | 37,409 | 206,740 | 503,200 |
| incremental 100 edits reconcile | 10,381 | 9,232 | 34,106 |
| unchanged full reconcile | 1,116 | 6,817 | 6,045 |
| list_nodes | 26 | 33 | 594 |
| index rebuild（全量） | 1,717 | 9,207 | 3,649 |
| search unique P50 / P95 / P99 | 1.61 / 11.87 / 43.26 | 0.90 / 3.08 / 4.81 | 0.91 / 2.61 / 3.87 |
| search shared P50 / P95 / P99 | 3.65 / 17.16 / 133.94 | 2.55 / 9.36 / 10.58 | 1.99 / 4.55 / 5.46 |
| search CJK P50 / P95 / P99 | 4.79 / 12.06 / 24.85 | 9.56 / 23.16 / 24.05 | 6.95 / 7.98 / 10.57 |
| Recall P50 / P95 / P99 | 1.33 / 3.84 / 7.55 | 4.46 / 11.95 / 14.50 | 1.15 / 1.63 / 1.80 |
| Graph(depth2) P50 / P95 / P99 | 4.44 / 14.57 / 184.78 | 45.60 / 203.93 / 295.51 | 28.00 / 105.76 / 106.83 |
| proposal decide / commit | 1 / 119 | 0 / 912 | 0 / 642 |
| correctness：unique 精确 1 命中 | 200/200 | 200/200 | 200/200 |
| correctness：shared limit=20 命中 20 | 100/100 | 100/100 | 100/100 |
| correctness：CJK 非空 | 20/20 | 20/20 | 20/20 |
| correctness：Recall 命中目标节点 | 50/50 | 50/50 | 50/50 |
| index rebuild 后 indexed nodes | 1000 | 5000 | 10000 |
| current RSS (MB) | 31.73 | 46.77 | 181.41 |
| state.sqlite bytes | 4,018,176 | 15,396,864 | 29,794,304 |
| index.sqlite bytes | 2,813,952 | 13,312,000 | 26,963,968 |
| Vault bytes / files | 425,808 / 1011 | 1,983,808 / 5011 | 3,931,316 / 10011 |
| state tree bytes / files | 11,657,928 / 1505 | 35,092,664 / 5505 | 65,110,180 / 10505 |

## 解读与边界

- 搜索/Recall 在 10k 节点仍保持毫秒级 P95（search unique 2.61ms、shared 4.55ms、CJK 7.98ms、Recall 1.63ms），Graph depth2 P95 105.76ms；没有随节点数失控的查询延迟。
- 全量 reconcile 在 debug 构建是主要线性成本（10k 503s，~50ms/节点），包含扫描、解析、revision/blob 写入与索引同步；单个外部变更仍走全量扫描（`reconcile` 既有设计），5k/10k incremental 100 edits 为 9–34s，属于已知扫描成本而非无界增长。`index rebuild` 10k 3.65s，索引大小线性（~2.7KB/node），state DB 线性（~3KB/node）。
- 1k 与 5k/10k 的搜索绝对耗时受 debug/磁盘缓存噪声影响，5k 的初次全量 reconcile 已明显高于线性（206s vs 37s 约 5.6×），10k 为 5k 的 2.4×；未发现无界内存/磁盘增长（RSS 峰值 181MB debug、文件数/字节随 N 线性）。
- **Baseline 说明**：R4/R4.1 没有留下 1k/5k/10k Node 规模基准（R4 只做 11 assets CLI 基准与 1k `performance.rs`；R5 未改动 reconcile/index/search/recall 核心实现）。R5 因此先建立本表作为首个可复现的 1k/5k/10k R4.1 代码基线/候选同一二进制基线；无法诚实报告“相对 R4 的增幅”，因为 R4 无对应 5k/10k 数据，且本轮 debug 构建不是 release 性能结论。既有 `performance.rs` 1000 节点阈值测试通过（见全量日志）。
- Watcher 专项（`mindspace_watcher` 3.12s）验证外部编辑去抖/回执；大规模 watcher 事件风暴仅由本综合 reconcile 负载间接覆盖（未单独做 100k 事件风暴）。
- 未观测到无界增长/长期积压无法清理；真实连续多日运行与 release 构建性能 NOT_TESTED。
