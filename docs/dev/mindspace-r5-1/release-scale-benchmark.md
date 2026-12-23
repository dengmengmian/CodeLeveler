# Release 规模与性能基准（1k / 5k / 10k / 20k Stress）

## 结论

- **1k / 5k / 10k（Release，默认配置）全部通过**：数据集正确性 100%，搜索（unique/shared/CJK）、Recall、Graph(depth=2) 均保持毫秒级（10k 节点 P95：search ≤2.37ms、Recall 0.57ms、Graph 9.18ms），索引与状态存储随节点数线性增长，无无界内存/磁盘跳变。
- **20k Stress 分两层结果**：
  - **默认产品限制（10,000 files）**：20k Vault 被明确截断保护（`truncated: true`、warning `file limit 10000 reached`、未假装成功）；证据 `scale-20000.log`。这是既有安全/资源上限，不是静默丢数据。
  - **提高扫描上限后的 20k 压力基准**：通过显式基准配置 `max_scan_files=25000` 运行（测试环境变量，非用户 TOML 配置项）后 **全部通过**：正确性 100%，Search P95 ≤1.25ms、Recall P95 0.65ms、Graph P95 23.53ms，RSS 349MB，状态树 124MB；证据 `scale-20000-raised.json`。
- **已知瓶颈**：全量 `reconcile` 是主要成本（10k 节点 278.5s、20k 399s；Release；受并行测试/磁盘影响，数值为本机实测）。它包含扫描、解析、revision/blob 写入与索引同步；单次增量变更目前仍走全量扫描（R5 既有设计），本轮未改算法。产品默认 10k 文件上限也保留；>10k Vault 的真实用户配置入口在本轮未暴露（列为剩余缺口）。

## 环境与数据集

- 机器：macOS Darwin 25.6.0 arm64，8 核；`rustc 1.90.0`；`profile=release`。
- 测试：`capabilities/leveler-mindspace/tests/r5_scale.rs`，固定 seed `r5-scale-seed-20261223-v1`；确定性合成数据集（20 目录、CJK+ASCII 词、wikilinks、资产 chunks/OCR、relations、sources、observations、proposals、attention、tombstones；500 节点第二 revision）。
- 1k/5k/10k：`target/release/deps/r5_scale-... r5_scale_benchmark --ignored --nocapture`；`evidence/scale/scale-{1000,5000,10000}.json`、日志。
- 20k 默认限制：`R5_SCALE_NODES=20000`（默认 `max_scan_files=10000`）→ 明确截断 warning（`scale-20000.log`）。
- 20k raised：`R5_SCALE_NODES=20000 R5_SCALE_MAX_SCAN_FILES=25000` → `scale-20000-raised.json`。
- 说明：JSON key `incremental_100_edit_reconcile` 沿袭旧名，代码实际修改 `min(N,500)` 个节点（1k/5k/10k/20k 均为 500 个第二 revision 编辑）。

## 全量 reconcile / 操作耗时（毫秒）

| 操作 | 1k | 5k | 10k | 20k（raised） |
| --- | ---: | ---: | ---: | ---: |
| generate_corpus | 68 | 298 | 840 | 1,315 |
| open_existing | 1 | 1 | 1 | 1 |
| initial_reconcile | 21,942 | 131,633 | 278,507 | 398,948 |
| incremental 500-edit reconcile | 4,376 | 5,567 | 12,256 | 8,686 |
| unchanged reconcile | 62 | 390 | 581 | 2,407 |
| list_nodes | 1 | 6 | 9 | 34 |
| index_rebuild | 101 | 672 | 946 | 2,426 |
| proposal_decide | 0 | 0 | 1 | 0 |
| proposal_commit | 29 | 97 | 146 | 321 |

## 查询延迟（毫秒：P50 / P95 / P99）

| 查询 | 1k | 5k | 10k | 20k raised |
| --- | --- | --- | --- | --- |
| search unique | 0.45 / 0.76 / 1.03 | 0.50 / 0.74 / 1.53 | 0.44 / 0.55 / 0.78 | 0.43 / 0.57 / 0.70 |
| search shared (limit 20) | 0.71 / 0.90 / 1.11 | 0.85 / 1.26 / 1.73 | 0.77 / 1.14 / 1.66 | 0.83 / 1.25 / 1.46 |
| search CJK | 1.29 / 1.39 / 1.41 | 1.97 / 2.57 / 2.71 | 2.10 / 2.36 / 2.43 | 3.34 / 3.54 / 3.60 |
| Recall | 0.46 / 0.65 / 1.02 | 0.58 / 1.59 / 4.26 | 0.48 / 0.57 / 9.41 | 0.47 / 0.65 / 0.79 |
| Graph depth 2 | 1.12 / 1.67 / 1.70 | 5.50 / 6.58 / 6.83 | 8.70 / 9.18 / 9.37 | 22.88 / 23.53 / 24.15 |

## 正确性门禁（全部 100%）

| 检查 | 1k | 5k | 10k | 20k raised |
| --- | --- | --- | --- | --- |
| unique 查询精确命中 1 条 | 200/200 | 200/200 | 200/200 | 200/200 |
| shared 查询返回 20 条 | 100/100 | 100/100 | 100/100 | 100/100 |
| CJK 查询非空 | 20/20 | 20/20 | 20/20 | 20/20 |
| Recall 命中目标节点 | 50/50 | 50/50 | 50/50 | 50/50 |
| index rebuild 后节点数 | 1000 | 5000 | 10000 | 20000 |
| reconcile adopted | 1000 | 5000 | 10000 | 20000 |

## 资源与磁盘（Release）

| 指标 | 1k | 5k | 10k | 20k raised |
| --- | ---: | ---: | ---: | ---: |
| current RSS (MB) | 36.08 | 106.11 | 192.97 | 349.20 |
| index.sqlite bytes | 2,813,952 | 13,312,000 | 26,963,968 | 53,272,576 |
| state.sqlite bytes | 4,022,272 | 15,384,576 | 29,937,664 | 58,503,168 |
| state tree bytes / files | 11.64MB / 1505 | 35.09MB / 5505 | 65.25MB / 10505 | 124.06MB / 20505 |
| vault bytes | 425,808 | 1,983,808 | 3,931,316 | 7,866,316 |

- 内存约 17.4 KB/节点（10k–20k 增量：156MB / 10k 节点），索引约 2.66 KB/节点，state DB 约 2.93 KB/节点；无超线性爆炸（20k 在并发 Desktop/TUI 测试下测得，初始 reconcile 时间可能偏高）。
- 与 R5 debug 基线对比（同机不同时段，仅参考）：10k initial reconcile debug 503.2s → release 278.5s（约 1.8×），query 延迟从数毫秒到十余毫秒降到亚毫秒~数毫秒。

## 局限 / 未做

- 20k 只能在提高扫描上限的基准配置下完成；产品 TOML 当前没有暴露 `max_scan_files` 配置，也没有把默认上限提升到 20k。>10k 真实 Vault 的行为是明确截断 warning，而不是完整索引。
- 基准为合成确定性语料，不代表真实复杂 Markdown/大附件/密集 wikilink 分布；未单独做 100k watcher 事件风暴。
- `current_rss_mb` 为进程采样瞬时值，不是峰值（RSS 为 `ps` 当前值）；未做长时间内存泄漏观测（Phase 6 暂缓）。
- 无跨平台（Linux/Windows）Release 数字。
