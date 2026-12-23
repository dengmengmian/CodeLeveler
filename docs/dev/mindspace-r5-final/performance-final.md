# R5 Final 性能与规模验证

## 结论

在最终候选 Release 构建（`cargo build --release`，commit `c25db4161a0c`，clean tree）上，使用确定性合成混合数据集重新执行 1k / 5k / 10k 默认配置基准：数据正确性 100%，查询延迟保持亚毫秒~毫秒级，索引与状态存储线性增长，无无界资源增长；10k 全量 Reconcile 仍是主要成本（受本机磁盘/CPU 影响，见实测数字）。20k 默认完整扫描仍不支持（产品默认 `max_scan_files=10,000`，明确截断 warning）；R5.1 的 20k raised cap（`R5_SCALE_MAX_SCAN_FILES=25000`）历史结果继承并继续披露。PDF/OCR 资源上限已代码核对并有既有 bounded 测试通过。

**环境**：macOS 27.2.1（Darwin 27.2.0 arm64，16 核），rustc 1.90.0，profile=release；合成数据集固定 seed `r5-scale-seed-20261223-v1`，20 目录、CJK+ASCII 词、wikilinks、assets（chunks/OCR）、relations、sources、observations、proposals、attention issues、tombstones、500 节点第二 revision。测试 `capabilities/leveler-mindspace/tests/r5_scale.rs`；原始日志与 `/usr/bin/time -l` 资源采样在 `evidence/scale/`。

## 数据集（混合 Node/Asset/Revision/Source）

| 项 | 1k | 5k | 10k |
| --- | ---: | ---: | ---: |
| nodes | 1,000 | 5,000 | 10,000 |
| relations | 999 | 4,999 | 9,999 |
| revisions | 1,501 | 5,501 | 10,501 |
| sources | 1,000 | 1,000 | 1,000 |
| observations | 200 | 200 | 200 |
| proposals | 20 | 20 | 20 |
| assets | 10 | 10 | 10 |
| extracted_chunks | 10 | 10 | 10 |
| visual_ocr_chunks | 20 | 20 | 20 |
| attention_issues | 20 | 20 | 20 |
| tombstones | 10 | 10 | 10 |
| vault_files | 1,011 | 5,011 | 10,011 |

## 操作耗时（ms，Release）

| 操作 | 1k | 5k | 10k |
| --- | ---: | ---: | ---: |
| generate_corpus | 79.0 | 317.0 | 683.0 |
| open_existing | 1.0 | 1.0 | 1.0 |
| initial_reconcile | 20,615.0 | 108,052.0 | 190,964.0 |
| incremental_100_edit_reconcile | 4,987.0 | 5,343.0 | 4,938.0 |
| unchanged_reconcile | 55.0 | 266.0 | 614.0 |
| list_nodes | 1.0 | 4.0 | 8.0 |
| index_rebuild | 105.0 | 443.0 | 1,304.0 |
| proposal_decide | 0.0 | 0.0 | 0.0 |
| proposal_commit | 26.0 | 51.0 | 122.0 |

## 查询延迟（ms：P50 / P95 / P99）

| 查询（P50 / P95 / P99 ms） | 1k | 5k | 10k |
| --- | --- | --- | --- |
| Search unique | 0.49 / 0.72 / 0.83 | 0.45 / 0.60 / 0.72 | 0.45 / 0.60 / 0.68 |
| Search shared (limit 20) | 0.65 / 0.74 / 0.78 | 0.66 / 0.83 / 0.88 | 0.69 / 0.82 / 0.93 |
| Search CJK | 1.13 / 1.40 / 1.49 | 1.54 / 1.66 / 1.81 | 1.94 / 2.15 / 2.20 |
| Recall | 0.47 / 0.67 / 0.81 | 0.46 / 0.60 / 0.70 | 0.45 / 0.60 / 0.63 |
| Graph depth 2 | 0.94 / 1.07 / 1.07 | 3.44 / 3.90 / 4.07 | 6.64 / 7.42 / 9.03 |

## 正确性门禁

| 检查 | 1k | 5k | 10k |
| --- | ---: | ---: | ---: |
| CJK queries non-empty | 20/20 | 20/20 | 20/20 |
| Recall target hits | 50/50 | 50/50 | 50/50 |
| Index rebuild node count | 1,000 | 5,000 | 10,000 |
| 测试断言：unique/shared 查询 | PASS | PASS | PASS |

## 资源与磁盘（Release）

| 指标 | 1k | 5k | 10k |
| --- | ---: | ---: | ---: |
| current RSS（JSON 采样, MB） | 37.6 | 116.8 | 202.8 |
| /usr/bin/time max RSS (MB) | 37.58 | 116.78 | 206.47 |
| /usr/bin/time peak footprint (MB) | 30.8 | 67.58 | 115.86 |
| /usr/bin/time wall (s) | 27.16 | 116.3 | 201.23 |
| CPU user / sys (s) | 0.92 / 3.03 | 4.57 / 15.74 | 5.25 / 15.93 |
| index.sqlite bytes | 2,813,952 | 13,312,000 | 26,963,968 |
| state.sqlite bytes | 4,009,984 | 15,409,152 | 29,900,800 |
| state tree MB / files | 11.10 / 1,505 | 33.48 / 5,505 | 62.18 / 10,505 |
| vault bytes | 425,808 | 1,983,808 | 3,931,316 |

## 本轮结论与边界

- **性能回归**：1k/5k/10k 时延/资源数量级与 R5.1 Release 基线一致（同机不同时段有波动；不再使用 debug 数字比较）；查询 P95 均远低于交互阈值，10k Reconcile 耗时仍是主要瓶颈、未改算法。
- **Watcher 与 Index Rebuild**：`mindspace_watcher` 回归通过（外部编辑 debounce/self-write 忽略/批量边界）；`search_and_index::index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds` 与 `r4_assets::rebuild_index_reincludes_assets_and_missing_index_is_reported` 通过；scale 中 `index_rebuild` 正确索引全部节点（1k/5k/10k）。未做 100k watcher 事件风暴。
- **10k Reconcile 正确性**：`r5_scale` 校验 adopted=节点数、index rebuild 后节点数=节点数、unique/shared/CJK search、Recall、Graph；全部 100%。Reconcile 扫描上限默认 10,000 文件；本基准 10k Vault 文件（10,011）内正常完成，无截断。
- **20k 继承披露**：R5.1 默认配置 20k Vault 明确 `truncated: true` / `file limit 10000 reached`（不静默丢数据、不假装完整索引）；`R5_SCALE_MAX_SCAN_FILES=25000` 历史压力结果 100% 正确（Search P95 1.25ms、Recall 0.65ms、Graph 23.53ms、RSS 349MB、索引 53MB）。本轮未重跑 20k（Reconcile/上限逻辑未变，继承证据见 `docs/dev/mindspace-r5-1/evidence/scale/scale-20000*.{json,log}`）；**产品默认 20k 完整扫描仍不支持**。
- **PDF / OCR 资源上限核对**：
  - `MAX_ASSET_BYTES = 64 MiB`；导入/读取/哈希均 bounded；长文本提取 `MAX_EXTRACTED_CHUNKS = 512`、`MAX_TOTAL_EXTRACTED_CHARS = 4,000,000`、`MAX_CHUNK_CHARS = 2,000`，`r4_assets::long_documents_are_bounded_and_partially_reported` 通过（partial + warning + 原文件完整）。
  - PDF：`MAX_PDF_PAGES = 2000`、单页解压 `MAX_PDF_PAGE_DECOMPRESSED_BYTES = 8 MiB`；渲染 `MAX_PDF_RENDER_BYTES = 64 MiB`、`MAX_PDF_RENDER_PAGES = 2000`、`MAX_PDF_RENDER_EDGE = 2048`、`MAX_RENDER_PIXELS = 12,000,000`；图像 `MAX_IMAGE_BYTES = 20 MiB`、`MAX_PIXELS = 40,000,000`、`MAX_DIMENSION = 2048`。
  - 视觉输出：文本 64k chars、描述 16k、列表 ≤100×2k、elements ≤100、结果编码 ≤256KiB、page ≤2000；`r41_visual::visual_rows_are_bounded_and_deterministic` 通过。
  - 未在真实超大 PDF/图像上做持续 CPU/RSS 压力测试；上限测试与代码常量核对通过。
- **代码等价说明**：最终提交 `3bb72b9b` 仅将 `let Some(x)=... else { return None; }` 改为等价的 `?` 以满足 clippy；行为一致，最终 main Release 身份由 `final-main-validation.md` 记录。
- **未测**：真实复杂 Markdown/大附件/密集 wikilink 分布、长时内存泄漏（Phase 6 DEFERRED）、Linux/Windows Release、100k watcher storm、20k 默认全量扫描。

## 证据

- 本轮：`evidence/scale/build.log`、`scale-{1000,5000,10000}.{json,log,time.log}`；`evidence/gates/test-leveler-mindspace.log`（r5_scale ignored 未在普通测试运行）、`test-app-mindspace.log`（watcher）、`test-tui.log`。
- 继承：`docs/dev/mindspace-r5-1/release-scale-benchmark.md` 与 `evidence/scale/scale-20000*`、`docs/dev/mindspace-r5-1/evidence/scale/scale-10000.json` 等。