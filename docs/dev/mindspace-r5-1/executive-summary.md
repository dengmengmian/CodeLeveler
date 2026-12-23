# MindSpace R5.1 — Local V1 Product Closure & Memory Efficiency（最终纪要）

## 最终状态

| 状态 | 结果 |
| --- | --- |
| 实现 | **IMPLEMENTATION COMPLETE**（分支 `mindspace-r5-1`，HEAD `b625916b`；生产代码与 `fbc2deab` 相同） |
| 验证 | **VALIDATION COMPLETE**（核心真实环境/回环/规模/回归已跑；Phase 6 长时项按用户指示暂缓；完整 100/10 生命周期矩阵未跑；详见 `acceptance-matrix.md`） |
| 提交 | **COMMITTED**（本地分支提交，未 push；main 有并行未提交改动，**NOT INTEGRATED**） |
| 安装/发布 | **未安装、未替换 `/opt/homebrew/bin/leveler`、未 tag、未 push** |
| 候选产物 | Debug `target/debug/leveler` `40b8fc7b…`；Release `target/release/leveler` `ba7d0b6b…`；见 `candidate-manifest.json` |

> 未完成/边界集中记录在 `remaining-gaps.md` 与 `acceptance-matrix.json`；本纪要不会把未验证项写成 PASS。

## 一、结果总览

### 1. Desktop 产品闭环（Phase 1）

新增 Runtime typed 命令/事件 + Desktop 两页：**Token 与成本**、**备份与切换**；Legacy/disabled 模式下也能进入；覆盖：

- 一致备份创建/列表/校验（SQLite 在线快照 + BLAKE3 manifest + manifest checksum）、恢复预检（替换/移位、Forget 复活阻断、磁盘/目标/Space 检查）、Apply Restore（staging、displaced Vault/State 保留、索引重建、搜索立即可用）。
- Cutover 启用/回滚/再启用：保留 Legacy 与 MindSpace 各自数据；原子写 `[mindspace].enabled`；阻断活跃 lease/pending/commit intent/未完成分析；配置 hash 与切换日志。
- Usage/Cost：lane（round/memory_capture/memory_dream/...）与 Provider/Model 聚合，时间范围过滤，cached/fresh/reasoning，成本仅在已计价请求显示（未知不伪造为 0）。
- 修复基线真实缺陷：非 MindSpace 模式不可达、状态轮询自激、cutover 字段错/读空、方向值 `to_mindspace` vs `to_mind_space`、DOM 节点错、ESLint browser globals、Cutover 逻辑留在 CLI。
- 真实 Electron + Bridge + Runtime + DeepSeek 最终复跑 **PASS**：`passed=true, page_errors=[]`，20 张 1600×1000 / 1280×800 / 960×600 深浅截图（横向溢出全部 0），创建/校验/恢复/displaced、审批提交、回滚/再启用/reload 持久化、fresh-session 召回中英文代号均通过；证据 `evidence/desktop-real/`。

### 2. Organizer Token 成本（Phase 2，真实 A/B）

- 基线：124 样本 3 轮真实 Provider，中位总 Token 385,727、quality 91.1%（样本+门禁 error 7–8）。
- 优化：压缩 organizer payload 与 prompt（保留证据/规则/安全语义），v3 3 轮中位总 Token **266,393（−30.94%）**、Fresh Input **−67.05%**、quality **97.6%（≥96%）**、安全 100%、median gate error 0。
- 中途失败迭代（首版丢文件名 stem 导致 naming_gate 47 失败；次版 update/conflict 回归）均保留未隐藏；R2 真实 Provider 传输错误及 S098 update/conflict 波动已披露。详见 `organizer-*.md`、`knowledge-quality-regression.md`。

### 3. 全任务生命周期 Token A/B（Phase 3）

- 真实 DeepSeek 3 模式 × 7 任务：Disabled 对照召回 0/2（无记忆符合预期）、编码 2/2；Legacy 与 MindSpace 召回/更新/编码 **全对**。
- MindSpace vs Legacy：总 Token **−18.63%**、Fresh Input **−34.17%**、输出 −13.65%、成本 −18.46%（$0.028937→$0.023595）。
- 由真实测试暴露并修复 **中文自然语言 recall fallback 前缀挤占** 缺陷（全句 token 均匀抽样 ≤24；新增先红后绿回归 `chinese_natural_language_query_recalls_topic_after_generic_prefix`）；修正了测试 sibling HOME/workspace 绕过与语言不匹配问题。完整 100 对话/10 编码矩阵 **NOT_RUN**。详见 `lifecycle-token-ab.md`。

### 4. 真实 Obsidian 兼容（Phase 4）

真实 Obsidian 1.9.12 隔离 profile/vault：26/26 检查 PASS（MindSpace→Obsidian 可见、Obsidian 批量新增/编辑/移动/删除/frontmatter 保留/wikilink/资产/Graph/无循环写入/多次 reconcile 幂等/重启一致/`.obsidian` 未触碰）。见 `obsidian-validation.md`、`evidence/obsidian/`。

### 5. Release 规模/性能（Phase 5）

Release 构建 1k/5k/10k 默认配置全部正确性 100%：10k 节点 Search P95 ≤2.37ms、Recall 0.57ms、Graph 9.18ms、RSS 193MB、索引 27MB；全量 reconcile 278.5s 为主成本。20k 默认档触发明确 `file limit 10000 reached` 截断保护；显式 `R5_SCALE_MAX_SCAN_FILES=25000` 的 20k 压力基准通过（100% 正确，Search P95 ≤1.25ms、Recall 0.65ms、Graph 23.53ms、RSS 349MB）。见 `release-scale-benchmark.md`。

### 6. Phase 6（按用户要求暂缓，不计 PASS）

`24h 稳定性 + 3 自然日 Dogfood` 明确 **DEFERRED / NOT_RUN**；可执行 Soak 脚本 `scripts/r51_runtime_soak.py` 已准备。见 `long-running-stability.md`, `real-dogfood-report.md`。

### 7. 安全/权限/故障恢复（Phase 7）

- 新增命令 IPC 白名单/严格字段、bridge 独立校验；backup id/timestamp 有界；direction 必填；未知字段拒绝。
- 现有 Space 权限隔离、Forget 持久化/USING shared blob、CAS 冲突、路径/符号链接/文件名、secret 写入拒绝、Prompt 不可信数据包装、SIGKILL 恢复、持久化恢复与并发审批测试全部通过（`leveler-mindspace` 126、CLI 15、App 选定 39、Desktop 422）；`evidence/desktop-real` 与 `mindspace_r51_maintenance` 验证真实 restore/displaced/rollback。
- 未做：真实恶意 Prompt Injection/OCR 在线对抗样本、ENOSPC/断电 OS 级注入、Windows/Linux。见 `security-and-permission-regression.md`, `fault-injection.md`。

### 8. 全量工程回归（Phase 8）

`workspace check --all-features`、受影响 clippy（0 warnings）、arch（PASS，50 packages/64 rules）、schema（3/3）、MindSpace 126、存储 287、协议 177、App 39、CLI 15、TUI 3225、Desktop 422 全通过；**全局 `cargo fmt --all --check` 因 4 个未改的既有基线文件 FAIL**（非本轮引入；本轮所有文件 rustfmt 通过）。未运行 workspace 全量 `cargo test` 与外部 Release 实验室。见 `full-regression-report.md`。

### 9. 集成、候选与清理（Phase 9）

- 分支提交：`8a59c3b0`（功能）、`fbc2deab`（merge main `258e25c8`）、`b625916b`（Desktop 验收脚本匹配修正）。
- 终端产物已构建并记录 SHA-256（见 `candidate-manifest.json`）；隔离临时目录/进程/首次运行残留已清理（见 `integration-and-cleanup.md`）。
- **未合入本地 main**：main 有并行会话未提交的 TUI 改动（含同一文件 `runtime_apply.rs` 不同 hunk）和运行中的 daemon；本轮严格遵守“保留并行改动、不 stash/不覆盖”，没有触碰 main 工作区。可在其 WIP 收口后合入已合并 `258e25c8` 的分支。

## 二、交付物索引（`docs/dev/mindspace-r5-1/`）

| 类别 | 文件 |
| --- | --- |
| 总览/验收 | `executive-summary.md`, `acceptance-plan.md`, `acceptance-matrix.md`, `acceptance-matrix.json`, `remaining-gaps.md`, `overview.html` |
| 环境/基线 | `environment-readiness.md`, `baseline-audit.md`, `r6-readiness.md` |
| Desktop | `desktop-product-validation.md`, `desktop-ui-evidence.md` |
| Organizer | `organizer-cost-baseline.md`, `organizer-cost-attribution.md`, `organizer-optimization.md`, `organizer-ab-results.md`, `knowledge-quality-regression.md` |
| 生命周期 | `lifecycle-token-ab.md` |
| Obsidian | `obsidian-validation.md` |
| 规模/长时 | `release-scale-benchmark.md`, `long-running-stability.md`, `real-dogfood-report.md` |
| 安全/故障/切换 | `security-and-permission-regression.md`, `fault-injection.md`, `memory-cutover-validation.md` |
| 工程/实现 | `implementation-ledger.md`, `full-regression-report.md` |
| 候选/清单 | `integration-and-cleanup.md`, `candidate-manifest.json`, `EVIDENCE_MANIFEST.md`, `EVIDENCE_MANIFEST.json` |
| 原始证据 | `evidence/`（121 个文件：真实 Desktop/Obsidian/Organizer/Lifecycle/Scale/自动化测试日志/失败与迭代保留） |

## 三、一句话结论

R5.1 的本地 V1 产品功能（Desktop 维护/用量、备份恢复、Cutover、组织器成本优化、Obsidian 兼容、自然语言 recall 修复、Release 规模与工程门禁）有真实可复现证据；**Phase 6 按用户指示暂缓、完整 100/10 A/B 未跑、main 因并行未提交改动未集成**，因此交付状态为 **COMMITTED / NOT INTEGRATED**，而不是“全部完成已上线”。
