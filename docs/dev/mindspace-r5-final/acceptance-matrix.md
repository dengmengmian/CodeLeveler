# R5 Final Acceptance Matrix

## Final Gate 判定（限定 macOS arm64 本地 V1）

| Gate | 状态 | 证据 / 依据 |
| --- | --- | --- |
| R51_INHERITANCE | **PASS** | `inheritance-ledger.md`；`8d54bd97` ancestor；产品树到 `7cd626aa` 未变；本轮确定性/冒烟/真实重跑 |
| BRANCH_ISOLATION | **PASS** | `baseline.md`、`ui-parallel-interface-contract.md`；独立 worktree；主/UI V1 未触碰 |
| DATA_INTEGRITY | **PASS** | 权威/派生分离审计；`leveler-mindspace` 137 tests；Forget/Proposal/Vault/Asset/Visual/Index 回归；`backup-restore-final.md` |
| BACKUP_CONSISTENCY | **PASS** | 10 场景（备份 lease/权限/编辑中/Commit/Forget/篡改/缺失/索引/forget revival）；`backup-restore-final.md` |
| RESTORE_CORRECTNESS | **PASS** | 正常/新 HOME/崩溃恢复/真实 SIGKILL/lease/displaced/索引重建；`backup-restore-final.md`、`fault-injection.md` |
| FORGET_RESTORE_SAFETY | **PASS** | node + external asset/source/revision/visual/chunk 复活检测；tombstone-first/quarantine/rebuild 不复活；`fault-injection.md` |
| MEMORY_CUTOVER | **PASS** | 单一路由/fail-closed/cutover 测试 + 真实 Desktop R51 切启；`cutover-rollback-final.md` |
| MEMORY_ROLLBACK | **PASS** | CLI/cutover 单测 + 真实 Desktop R51 回滚/再启用/配置保持；`cutover-rollback-final.md` |
| NO_DUAL_WRITE | **PASS** | `mindspace_switch`、`mindspace_r5_final_routing`（Legacy sentinel 保持/0 legacy 请求）、CLI gate、真实 Desktop `legacy_memory_files=0` |
| NO_DOUBLE_RECALL | **PASS** | `KnowledgeRoute` 单后端注入；fail-closed/disabled/switch/recall 回归；真实新 Session 单路召回 |
| LEGACY_DATA_PRESERVATION | **PASS** | cutover/rollback 不迁移/不删除；Legacy sentinel 字节/目录保留；MindSpace Vault/state 保留 |
| KNOWLEDGE_QUALITY | **PASS** | 代码未变；确定性 124 样本 7 gates；真实 4 样本 exact 100%；继承 R5.1 124×3 97.6%；`knowledge-quality-final.md` |
| ORGANIZER_REGRESSION | **PASS** | Prompt/Schema/Gate/Model Resolver 未改；确定性 gate + prompt cost + 真实 smoke PASS；历史失败样本覆盖 |
| TOKEN_COST_EVIDENCE | **PASS** | 继承 R5.1 Organizer −30.94%/−67.05% 与 Lifecycle −18.63%/−34.17%；本轮账本/Desktop 用量/空账本/费用未知语义验证 |
| SCALE_10K | **PASS** | Release 1k/5k/10k 正确性 100%、查询时延与 RSS/磁盘记录；`performance-final.md`、`evidence/scale/` |
| WATCHER_AND_RECONCILE | **PASS** | `mindspace_watcher` PASS；10k Reconcile/index rebuild 正确性 100%；100k storm 未测披露 |
| REAL_PROVIDER | **PASS** | 真实 DeepSeek 冒烟（Desktop R51/R3/R4/R4.1、Organizer smoke）；`real-product-acceptance.md` |
| REAL_DESKTOP | **PASS** | 真实 Electron 最终候选构建 R51/R3/R4/R4.1 `passed=true`、`page_errors=[]`；`evidence/desktop-*/` |
| REAL_TUI_PTY | **PASS** | `tui_r41_acceptance.py` 15/15 PASS，`requests=2`；`evidence/tui-pty.log` |
| OBSIDIAN_COMPATIBILITY | **PASS** | 真实 Obsidian 1.9.12 26/26 checks；`evidence/obsidian/`；插件/同步/移动端未测披露 |
| CODING_AGENT_REGRESSION | **PASS** | `leveler-agent --lib` 788 PASS；workspace check/clippy/arch；Runtime/Coding 未改 |
| LEGACY_MEMORY_REGRESSION | **PASS** | `memory_disabled_integration` 3、`mindspace_disabled` 1、`mindspace_switch` 1、`memory_integration` 28、CLI gate；`legacy-regression.md` |
| ARCHITECTURE_GATE | **PASS** | `./dev arch` PASS（50 packages / 64 rules / 0 ratchet）；`evidence/gates/arch.log` |
| PHASE6 | **DEFERRED** | 24h Soak / 3 自然日 Dogfood 用户暂缓，未运行 |
| FULL_100_10_AB | **NOT_RUN** | 未运行完整 100 对话/10 编码矩阵；仅继承 R5.1 3×7 |
| LOCAL_V1_ENGINEERING | **CLOSED** | 本矩阵限定 macOS 本地已验证范围 |
| MEMORY_CUTOVER_READINESS | **READY** | 受控切换能力与 fail-closed 已验证；未替用户执行安装版切换 |
| RELEASE_READINESS | **NOT_GO** | Phase 6/Windows/Linux/正式打包/发布/UI V1 未完成 |

## 本轮项目验收项

| 项 | 状态 | 证据 / 说明 |
| --- | --- | --- |
| Scope 1 数据可靠性（权威源/派生索引/事务恢复/CAS/外部编辑/幂等 Commit/Forget 不复活/延迟视觉结果/引用身份） | **PASS** | 权威模型审计 + `leveler-mindspace` 137 tests + App/CLI 回归；修复 Restore/Forget 复活/asset lease/Capture wakeup；`backup-restore-final.md`、`fault-injection.md` |
| Scope 2 Backup / Restore 10 场景 | **PASS** | 10 场景全部有本轮测试/真实进程终止证据；`backup-restore-final.md` |
| Scope 3 Memory Cutover / Rollback（Disabled/Legacy/MindSpace/Re-apply） | **PASS** | 10 项路由/数据/审批检查 + 真实 Desktop R51 + CLI/单元回归；`cutover-rollback-final.md` |
| Scope 4 知识质量与 Token | **PASS** | 代码未改继承真实 A/B；确定性 124 样本/gates、prompt cost、真实 4 样本 smoke、中文 Recall fallback 回归；`knowledge-quality-final.md`、`token-cost-final.md` |
| Scope 5 性能（1k/5k/10k/混合数据/Watcher/Index/资源/20k 披露） | **PASS** | Release 1k/5k/10k 本轮实测；20k raised/default 历史继承并披露；PDF/OCR 上限核对；`performance-final.md` |
| Scope 6 真实产品验收（19 项） | **PASS**（限定 macOS 本地） | 最终候选构建真实 Desktop R51/R3/R4/R4.1、Obsidian 26/26、TUI PTY 15/15、CLI、Provider、Coding Agent；断线注入未单独新增/首次初始化/UI V1 等缺口见台账；`real-product-acceptance.md` |
| 报告与证据交付 | **PASS** | `README.md`、`report.md`、本矩阵及全部 required 报告；`EVIDENCE_MANIFEST.json/md`；`evidence/` |
| 暂缓项保持 | **PASS（状态正确）** | Phase 6 DEFERRED/NOT_RUN；100/10 NOT_RUN；未启动长时任务；未将压缩回放冒充 dogfood |
| 本地 main 集成 / 最终 main 验证 / 清理 | **PASS / PASS / PASS** | `LOCAL_MAIN_INTEGRATION = PASS`（FF 到 `a27acb62`，并行 UI 改动保留）；`FINAL_MAIN_VALIDATION = PASS`（clean Release `083493b9...` + arch/check/clippy/schema/137/68+26/17/真实 Provider）；`R5_FINAL_CLEANUP = PASS`；详见 `final-main-validation.md`、`evidence/final-main-validation/` |

## 状态分类口径

- **PASS**：有真实可复现证据证明验收目标成立（限定 macOS arm64 本地环境）。
- **PASS_WITH_LIMITS**：核心目标成立但有已披露边界（见 `release-gap-ledger.md`）。
- **DEFERRED / NOT_RUN / NOT_TESTED / BLOCKED**：未验证，不计入 PASS。
- 最终本地 main 集成、构建身份、清理状态见 `final-main-validation.md` 与最终答复。