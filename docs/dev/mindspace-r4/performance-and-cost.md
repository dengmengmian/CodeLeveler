# Performance & Cost Baseline（R4）

> 环境：`darwin` aarch64，rustc 1.90.0，**debug（未优化）** 二进制 `target/debug/leveler`；隔离临时 HOME/Vault/state；合成 fixtures（`manual-zh.pdf` 17 KB、20 页 PDF 33 KB、DOCX 1.2–5.3 KB、大 TXT 914 KB、PNG/JPEG、扫描/损坏 PDF）。数值仅供 R4 基线参考，不代表 release/真实用户库；不进行 R5 Token 优化。

## 1. 导入/解析/索引（单文件，CLI wall time + `time -l` RSS）

| 场景 | 耗时 | 峰值 RSS | 结果 |
| --- | ---: | ---: | --- |
| init Space | 122 ms | 31.7 MB | rc=0 |
| 17 KB 中文 PDF（2 chunks） | 75 ms | 36.1 MB | parsed, indexed |
| 1.2 KB DOCX（6 chunks） | 31 ms | 34.2 MB | parsed, indexed |
| 114 B TXT（1 chunk） | 30 ms | 33.5 MB | parsed, indexed |
| 157 B PNG（metadata） | 29 ms | 32.9 MB | metadata_only, indexed |
| 834 B JPEG（metadata） | 33 ms | 32.9 MB | metadata_only, indexed |
| 938 B 扫描 PDF | 29 ms | 34.4 MB | text_unavailable rc=2，明确未 OCR |
| 49 B 损坏 PDF | 30 ms | 33.8 MB | failed rc=2，明确错误 |
| 20 页 PDF（20 chunks） | 116 ms | 36.5 MB | parsed, indexed |
| 600 段/120 表格行 DOCX | 98 ms | 40.6 MB | partial（512 chunk 上限），索引同步 |
| 12,000 行 / 914 KB TXT | 373 ms | 50.1 MB | partial（512 chunk 上限），索引同步 |
| 1600×1200 PNG 28 KB | 33 ms | 33.1 MB | metadata_only（不读整图像素，无 OCR/视觉） |

结论：常见文档导入+解析+同步索引在 debug 构建几十~100ms；有界资源（≤64MiB 原件、≤512 chunks、≤2000 PDF pages、≤4M chars）生效且部分结果显式 `partial`。

## 2. 去重、磁盘与状态

- 相同内容连续导入 5 次：全部 `deduplicated=true`，复用同一 `asset_id`；Vault 字节 `before=after=1,001,436`，`added=0`；每次约 23ms。
- 11 个 fixture assets：Vault `04-Resources/Assets` 合计 1,001,287 bytes（11 files）；state.db 约 6.84 MB（2 files）；输入原件总字节 1,001,287 -> 无额外原件副本（去重后）。
- 状态/列表：`status` 19ms（assets=11, indexed=11, parse_failed=1, text_unavailable=1）；`list` 22ms（total=11）；`verify-all` 32ms（11/11 原件哈希一致）。
- 搜索（CLI wall time 中位数，含进程启动）约 18–30 ms：
  - `ALPHA_R4_PDF` 19.2ms / 1 hit；`部署窗口` 19.4ms / 1；`GAMMA_R4_DOCX` 18.6ms / 1；`MULTI_PAGE_TOKEN_20` 18.7ms / 1；`LARGE_TXT_TOKEN_11000` 30.4ms / 1；`manual-zh.pdf` 18.2ms / 文件名 1；`TABLE_TOKEN_119` 18.0ms / 0（该行落在 512 chunk 截断后的 partial 区域，按预期不可检索）；`does-not-exist-xyz` 18.0ms / 0。
- 重建索引：删除 `index.sqlite` 后搜索明确 rc=1；`rebuild-index` 297ms 重建（含 11 assets 与 chunks），重建后搜索 20ms 命中；索引体积 2.82 MB（before/after 相同）。

## 3. 模型调用与上下文成本

- 资料默认仅本地解析与索引，**0 次外部 Provider 请求**（导入、列表、搜索、Recall 无模型调用）。
- 只有用户显式“生成资料知识提案”才发起 Organizer 模型请求；输入为有界精选片段：最多 8 个 chunks、每段 body ≤8 KiB，不发送整份文件字节；应用侧先做 `ensure_no_secret`，命中凭据样式直接拒绝、无请求（测试 `r4_asset_proposal_refuses_credential_like_document_evidence`）。
- 长文档不会一次性塞入请求：`focus` 或前 8 chunks；超限解析只保留前 512 chunks 并显式 partial。
- 真实 Provider 提案 + 新 Session Recall 的 token usage（`evidence/real-provider-r4-usage.log`，测试内通过 `ModelRuntime` 记录的 usage 事件；输入/输出/cached 为各会话累计）：
  - `proposal_session`（`memory_dream`，1 call）：input **3,082** / output **254** / cached **2,304**，latency 约 2,878 ms。该请求仅含 2 个 PDF 页面 chunk 片段、不是 17 KB 完整原件字节，且无图片数据。
  - `recall_session`（新 Session，2 calls：模型工具/回想轮 + 最终回答）：累计 input **17,865** / output **825** / cached **9,216**，各轮 latency 约 3.4–3.8 s。该会话由真实 Agent 流程驱动（非 R4 专有单次调用），Recall 注入的文档证据有界；R4 不新增 R5 Token 优化。
  - 先前同测试的确定性结果（`evidence/real-provider-r4.log`）另行保留了 asset/proposal/source/page/recall 证据；usage 重跑得到新的真实 ID `ast_01maf2takr6segws2qdeg6drxa` / `prop_01maf2tdjrswmmgys6e54k921c`、新 Session 回答仍为第 1 页并带真实来源引用。
- 说明：以上 token 仅统计实际 Provider 响应中的 usage；不把模型声明或估算当作真实账单。未做跨 Provider/模型成本比较与 R5 优化。
- R4 **不向 Recall 注入完整文档**：只注入 bounded search snippets（最多 3 hits，单条 snippet 有界），与既有 node recall 共享总字节预算；避免不必要 Token 消耗属正确性边界，不做 R5 Token 优化。
- 真实 Provider 验收中一次 PDF 提案 + 一次新 Session Recall 即完成页面级回答；不包含自动图像理解/OCR 请求（未实现、未计费）。

## 4. 取消与恢复

- CLI/Desktop R4 未暴露导入取消命令（`cancellation=NOT_EXPOSED`）；中断复制/解析失败由 journal + staging 恢复测试覆盖；不伪装取消成功。
- Reconcile 中资产恢复/重定位只对 pending 或 missing 资产执行 Vault 有界扫描（最多 50,000 条目），无缺失资产时零扫描。

## 5. 原始数据

`docs/dev/mindspace-r4/evidence/performance-r4.json`（及 `performance-r4.err` 为空）；脚本 `docs/dev/mindspace-r4/performance-bench.py`；真实 Provider usage 重跑日志 `evidence/real-provider-r4-usage.log`。
