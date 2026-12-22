# Search Evaluation (R1)

## 1. 结论

`CJK_SEARCH = PASS`

- 中文连续短语、中英混合、路径/标题、跨目录移动后的检索均通过**生产查询入口**（`MindSpaceService::search` 与真实二进制 `leveler mindspace search`）验证，不是仅索引单元测试。
- `index.sqlite` 可完全从 Vault + state 重建；缺失/损坏时查询显式返回 `IndexNotReady`（CLI 非零退出），不会返回假“无结果”。

## 2. 分词与索引设计

- 共享分词：`capabilities/leveler-memory/src/query_expansion.rs`
  - `tokenize_search_text`（索引端）：ASCII/Unicode 词小写；CJK run 输出 unigram + 相邻 bigram。
  - `tokenize_query`（查询端）：ASCII 词小写；CJK 单字用 unigram；2+ 字用相邻 bigram 且以 `AND` 组合（连续短语匹配）。
  - `build_fts_match_query`：每个 token 加引号并 `AND`，标点/引号/`OR`/`NEAR` 不进入 FTS 查询语法（特殊字符安全）。
  - 旧 `extract_keywords` 行为保持不变，供 Legacy `MemoryIndex`/FTS 使用。
- 同一 tokenizer 同时用于写入与查询：`leveler-mindspace/src/index.rs` 将 `tokenize_search_text` 结果写入 contentless `chunks_fts`；查询用 `build_fts_match_query` 生成 MATCH 表达式。
- 索引 schema 版本：`meta.schema_version`；未知/更新版本显式报错或要求 rebuild（`schema.rs` + `index.rs`）。
- 索引内容：每个 Node 一个 meta chunk（title/path/aliases）+ 正文 chunk（复用 `leveler-memory::chunker::chunk_markdown`）；Node 元数据/状态/路径/content_hash、typed relations、Wikilink 解析结果（resolved/unresolved）与 Source 引用均在 `index.sqlite` 投影中，所有行带 `space_id` 并在查询时过滤。
- 生命周期：默认排除 `deleted` 与 `archived`；`include_archived` 或显式 `statuses` 可选；分页 `limit/offset` 与 `truncated` 显式。
- 重建：`rebuild_index_file` 在临时 DB 写入后原子 rename 替换 `index.sqlite`；重建前 `open_existing` 校验 schema 标记与关键表可读，缺失/损坏返回 `IndexNotReady`。

## 3. 真实测试证据

单元（`capabilities/leveler-memory/src/{query_expansion,index,schema}.rs`）：
- CJK unigram/bigram、单字/短语查询一致性、中英混合、标点/引号/NEAR 安全转义、Legacy `extract_keywords` 不变；
- tokenized FTS round-trip（订单/订单结算/订单结算规则/结算规则/账单）与无匹配负例；
- Legacy 原始中文文档（未分词）说明旧 FTS 子串不可召回；
- schema version 缺失自动初始化、较新版本显式提示 rebuild。

集成（`capabilities/leveler-mindspace/tests/`）：
- `search_and_index::production_search_handles_cjk_mixed_title_path_and_lifecycle`：连续中文 `订单/订单结算规则/结算规则/账单`、混合 `Rust 异步`、`async_trait 运行时`、路径 `03-知识`、标题、archived 默认排除/显式包含/status 过滤。
- `search_and_index::index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds`：删 index → `IndexNotReady`、health not_ready → rebuild → 结果恢复；写坏字节 → 显式失败 → rebuild 恢复。
- `search_and_index::spaces_are_query_and_relation_isolated_in_shared_state`：同一 state/index DB 中两个 Space 检索互不串。
- `search_and_index::source_references_are_projected_and_removed_on_rewrite`：`mkp_sources` 解析→投影→改写移除。
- `vault_consistency::cjk_search_works_after_cross_directory_move`：跨目录移动后仍命中且 path 更新。
- `vault_consistency::external_rename_and_move_preserve_stable_identity`：移动后搜索路径正确。
- `forget_safety::privacy_forget_purges_revisions_blobs_index_and_blocks_recreation`：遗忘后重建索引不复活内容。
- `products/codeleveler/leveler-cli/tests/mindspace_commands.rs`：真实二进制进程 `init → reconcile → search(中文/混合) → graph → health → 删 index 失败 → rebuild-index → search 恢复 → forget → search 为空`。
- 性能：1000 节点首次 reconcile 17.89s（debug，含每文件 fsync）；search 0.82ms；rebuild 190ms；未变更 reconcile 111ms（`evidence/final-mindspace-performance.log`）。

## 4. 评估边界

- 汉字 bigram 召回对精确短语效果好，但同义词/语义召回不属 R1（R4/Dream 检索质量）；未做人工相关性标注评测。
- 1,000 节点已测；10,000 节点、release 构建与大语料索引膨胀属 R4/R5。
- 附件（PDF/图片）正文检索未实现（R4）。
