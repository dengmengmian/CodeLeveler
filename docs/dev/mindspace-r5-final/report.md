# MindSpace R5 Final — 本地 V1 工程收口报告

## 结论

在 macOS arm64 本地 V1 范围内，MindSpace R0–R5.1 成果完整继承，完成数据可靠性、Backup/Restore、Legacy Cutover/Rollback、单一路由、知识质量/Token 回归、性能基线、真实 Desktop/TUI/Provider/Obsidian/Coding Agent 验收与最终本地集成。本轮发现并修复 8 类真实可靠性/安全/路由缺陷，新增 16+ 回归测试与真实进程 SIGKILL Restore 场景，并将修复后的候选源码复验通过。

**限定结论：**

- `LOCAL_V1_ENGINEERING = CLOSED`（macOS arm64 本地已验证范围）
- `MEMORY_CUTOVER_READINESS = READY`（受控切换能力验证；未替用户执行安装版切换）
- `RELEASE_READINESS = NOT_GO`（Phase 6 未执行、Windows/Linux 与正式打包/发布未测、UI V1 未验收）

未验证/暂缓项完整列于 `release-gap-ledger.md`，不作为 PASS。

## 一、基线与继承

- 起点 `main` `7cd626aa` / Tree `71c5373d`，工作区 clean；R0–R5.1 正式提交均为祖先；`8d54bd97..7cd626aa` 产品树 diff 0 行，仅 R5.1 docs。
- 独立分支 `mindspace-r5-final` 与 Worktree `CodeLeveler-mindspace-r5-final`；主工作区与并行 `mindspace-ui-v1` Worktree（含未提交 Desktop UI 改动）未触碰。
- 详见 `baseline.md`、`inheritance-ledger.md`、`ui-parallel-interface-contract.md`。

## 二、本轮发现与修复

| # | 缺陷（真实影响） | 修复 | 回归 |
| --- | --- | --- | --- |
| 1 | Restore 无持久 journal/互斥锁，重试用固定 displaced 名并在开始时删除同名目录：进程终止/重试可能丢 displaced 用户数据、并发 Restore 竞争 | 持久 `RestoreJournal`（staging/swapping/applied，原子写 + fsync）+ `.r5-restore-*.lock` + 唯一 attempt 命名 + 阶段回滚/收尾 + 被杀 Restore 的 scope lease 释放；backup 存储迁移纳入校验并可逆 | 真实 CLI SIGKILL 测试；5 个恢复阶段/篡改/租约/备份库单测 |
| 2 | Restore post-validation 失败回滚路径可能把迁入新 state 的旧 `backups/` 随 stage 清理删除 | 迁移纳入成功路径；回滚前迁回 displaced state；统一 recovery 回滚 | `recovery_undoes_backup_store_handoff_on_rollback` |
| 3 | Forget 复活预检仅覆盖 Vault 文件与 nodes：恢复旧快照可绕过已 Forget 的 external asset / Source / 旧 Revision / Visual/Chunk | 扩展 tombstone 与备份 state 的 assets/sources/revisions/asset_visual_analyses/asset_chunks/asset source_ids 匹配；DB 读取失败 fail-closed | `forget_revival_preflight_detects_forgotten_assets_sources_and_revisions`；既有 node/CLI Forget 复活测试 |
| 4 | Capability Restore 预检不检查 active scope lease；Restore 自身无 lease/互斥；CLI 直接恢复可跨并发写 | 检查下沉 capability（App 重复检查删除）；Restore 获取 scope lease 并在其下二次 preflight；journal 恢复释放被杀 lease | `active_scope_lease_blocks_restore_until_released_and_restore_clears_ghosts` |
| 5 | Backup payload 默认权限（0644/0755）暴露明文 Vault/资产；外部编辑临时文件在遍历后消失导致整个备份失败；asset Forget 在 completion 前释放 lease | payload `0700/0600` 与 restore staging 收紧；Vault 消失文件记 `vanished_during_backup` excluded；`forget_asset` 持有 lease 到 completion | `backup_payload_is_owner_only`、`backup_while_vault_is_edited_stays_verifiable_and_restorable`、`commit_and_forget_are_busy_while_backup_holds_scope_lease` |
| 6 | MindSpace enabled（含 fail-closed）时 `/remember` 写 Legacy、QueryMemory 投影 Legacy；Legacy Dream/Flush/Toggle/Forget/Read 绕过路由；CLI `memory remember/forget` 写 Legacy | `interactive.rs` 全量路由 gate（enabled 即 MindSpace 所有权，Legacy 管理命令 fail-closed）；QueryMemory rollout=mindspace；CLI 写入 gate（只读 status/show 保留） | `mindspace_r5_final_routing`（真实 Runtime 事件/文件字节/0 legacy 请求）、CLI `legacy_memory_writes_fail_closed_when_mindspace_is_enabled` |
| 7 | MindSpace Capture worker 在 claim 空→释放 slot 窗口内收到新 turn kick 丢失唤醒，连续 turn 的第二条观察不会进入 Organizer | worker slot 增加 `rerun` 状态机：kick 命中活跃 worker 标记重 drain；取消不重跑；真实 R3 复现（第二代号 Capture 丢失）后修复验证 | `capture_worker_slot_tests` 2 tests；真实 R3 Desktop 连续中英文 turn 双代号 Proposal/召回 PASS |
| 8 | 既有 R3 真实验收提示词未禁止模型自行写文件/工具，模型直接写入 Vault 后 Organizer 不再创建提案，导致验收目标不稳定 | 验收脚本提示词明确“不要修改文件/调用工具，只回复确认”（测试脚本，不改变产品 UI/后端） | R3 最终真实运行 PASS；迭代失败证据保留 |

未改动：Organizer Prompt/Schema/Gate 算法、Recall 算法、Reconcile 算法、存储 schema、Client Protocol/Schema、Desktop UI 布局/视觉、Coding Agent Runtime。并行 UI V1 的文件所有权与接口保持见 `ui-parallel-interface-contract.md`。

## 二·附 来源/资产/OCR/视觉真实性复核

- Source/chunk/asset id 均由宿主从 MIME/页/块解析构造，模型不能提供 or 覆盖 `asset_id`/`source_id`/`chunk_id`；`mindspace_assets::r4_assets_organizer_rejects_model_supplied_asset_or_source_identity_fields`、`r4_organizer...` 通过。
- 视觉输出经严格 schema/负面 JSON 校验与有界字段限制，标记 `model_derived`、`not_validated`；原件哈希与人工确认/修正记录可追溯；`r41_visual`、R4.1 真实 Desktop 人工确认与 CAS 冲突通过。
- 来源引用在搜索/Recall 回答中回指真实 node/revision/source/page/chunk；R4 桌面真实召回与证据跳页通过。
- Forget 先写 tombstone/suppression（path/hash/id/文本指纹），延迟视觉结果因资产状态检查不可写回；索引重建不复活（`r5_quality`、`forget_safety`、CLI runtime kill）；恢复旧备份默认阻断 asset/source/revision 等复活。

## 三、验证结果摘要

| 范围 | 结果 | 关键证据 |
| --- | --- | --- |
| MindSpace Capability | PASS 137（1 ignored = scale）；新增 16 项 `r5_backup` + 5 项 recovery 单测 | `evidence/gates/test-leveler-mindspace.log` |
| App MindSpace/Memory | PASS 40（12 targets，含新 routing 测试）；App lib MindSpace 26（含 cutover/slot）；Legacy `memory_integration` 28 | `test-app-mindspace.log`、`test-app-unit-mindspace.log`、`test-memory-integration.log` |
| CLI MindSpace | PASS 17（5 targets，含真实 SIGKILL visual & restore、Legacy gate） | `test-cli.log` |
| Storage / Protocol / Schema | 287 PASS / 177 PASS / 3/3 PASS | `test-storage.log`、`test-client-protocol.log`、`schema-check.log` |
| Coding Agent / TUI / Desktop unit | 788 PASS / 3233 PASS (0 failed, 44 ignored) / 422 PASS；lint/typecheck/build PASS | `test-coding-agent.log`、`test-tui.log`、`desktop-*.log` |
| Workspace check / clippy / arch | PASS 0 warnings / PASS 0 warnings（7 crates）/ PASS 50 packages 64 rules 0 ratchet | `workspace-check.log`、`clippy.log`、`arch.log` |
| Organizer 质量 | 确定性 124 样本 7 gates PASS；prompt/payload cost PASS；真实 Provider 4 样本 exact 100% / gate 0；继承 R5.1 124×3 A/B | `test-organizer-*.log`、`knowledge-quality-final.md` |
| Token / 成本 | 继承 R5.1 Organizer −30.94% total / −67.05% fresh / 97.6% quality；Lifecycle −18.63% total / −34.17% fresh；本轮账本归因与 Desktop 用量展示验证 | `token-cost-final.md`、`evidence/desktop-real/` |
| Backup / Restore | 10 个必需场景 PASS；真实 SIGKILL Restore 恢复 PASS；新增 8 个安全/恢复回归 | `backup-restore-final.md`、`fault-injection.md` |
| Cutover / Rollback / 单一路由 | 10 项检查 PASS；真实 Desktop 切启/回滚/再启用/Reload；Legacy/Disabled/路由回归 PASS | `cutover-rollback-final.md`、`legacy-regression.md` |
| 性能（Release 1k/5k/10k） | PASS（数据与指标见 `performance-final.md`）；10k Full Reconcile 正确性/耗时统计；Watcher 与 index rebuild 通过；20k 历史证据继承并披露默认限制 | `performance-final.md`、`evidence/scale/` |
| 真实 Desktop | R51/R3/R4/R4.1 真实 Electron + DeepSeek 全 PASS（`page_errors=[]`，reload persistence，中英文代号召回） | `real-product-acceptance.md`、`evidence/desktop-*/` |
| 真实 Obsidian / TUI PTY | Obsidian 26/26 PASS；TUI PTY 15/15 PASS（requests=2） | `evidence/obsidian/`、`evidence/tui-pty.log` |
| Legacy / Coding Agent 回归 | 默认配置不变、off 契约不变、Coding Agent 788 PASS、未触碰并行 UI | `legacy-regression.md` |

（各计数以最终日志为准。）

## 四、真实产品验收要点（最终候选构建）

- Debug 验收二进制：`1.0.30 (d2abc9106990)`，SHA-256 `55becf50f4bc419e120ee47a09ecdb38a3a959eed617aeeaf2ed873d0f550e98`（产品源树与后续 `c25db416` 相同；后者只改 R3 验收提示词）。
- Release 身份（初建，clean tree）：`1.0.30 (c25db4161a0c)`，SHA-256 `286efa6ca2c370d4f8c00cc065c6f6d46af5a14e59e6ec98be2c482de8b6549f`；最终提交 `3bb72b9b` 仅等价 clippy 语法重构，最终 main Release 身份见 `final-main-validation.md`。
- R51 Desktop：`passed=true`、`page_errors=[]`，两代号 `LUMEN-MY02E0PC` / `VECTOR-MY02E0PC`，备份 `bk_1798026268_e3cb6cec6e0b`，displaced `.r5-pre-restore-vault-op_...-vault`，12 项布局溢出全 0，回滚/再启用/reload 持久化/召回通过。
- R3 Desktop：`ZEPHYR-MY02S9XJ` / `ORBIT-MY02S9XJ`，手工笔记版本恢复、双代号提案审批提交、Graph/Search、新 Session 召回、reload PASS；`legacy_memory_files=0`。
- R4 Desktop：PDF 导入/页码 Grounding/证据跳页/真实召回 PASS；`legacy_memory_files=0`。
- R4.1 Desktop：图片 OCR/人工确认/CAS 冲突/扫描 PDF OCR/文本 PDF 跳过/理解/来源 PASS；`legacy_memory_files=0`。
- Obsidian 1.9.12：26/26 检查 PASS；TUI PTY 15/15 PASS；CLI/配置测试 PASS。

## 五、Final Gate

```text
R51_INHERITANCE             = PASS
BRANCH_ISOLATION            = PASS

DATA_INTEGRITY              = PASS
BACKUP_CONSISTENCY          = PASS
RESTORE_CORRECTNESS         = PASS
FORGET_RESTORE_SAFETY       = PASS

MEMORY_CUTOVER              = PASS
MEMORY_ROLLBACK             = PASS
NO_DUAL_WRITE               = PASS
NO_DOUBLE_RECALL            = PASS
LEGACY_DATA_PRESERVATION    = PASS

KNOWLEDGE_QUALITY           = PASS
ORGANIZER_REGRESSION        = PASS
TOKEN_COST_EVIDENCE         = PASS
SCALE_10K                   = PASS
WATCHER_AND_RECONCILE       = PASS

REAL_PROVIDER               = PASS
REAL_DESKTOP                = PASS
REAL_TUI_PTY                = PASS
OBSIDIAN_COMPATIBILITY      = PASS

CODING_AGENT_REGRESSION     = PASS
LEGACY_MEMORY_REGRESSION    = PASS
ARCHITECTURE_GATE           = PASS

PHASE6                      = DEFERRED
FULL_100_10_AB              = NOT_RUN

LOCAL_V1_ENGINEERING        = CLOSED
MEMORY_CUTOVER_READINESS    = READY
RELEASE_READINESS           = NOT_GO
```

## 六、逐项判定依据

- **R51_INHERITANCE**：`8d54bd97` ancestor；产品树无变更；R0–R5.1 报告/证据完整；Organizer/Lifecycle A/B 代码未改；本轮重跑确定性/真实冒烟/Restore 相关边界。
- **BRANCH_ISOLATION**：独立分支/Worktree；主工作区与 UI V1 Worktree 未修改；UI V1 未提交改动未被触碰。
- **DATA_INTEGRITY**：权威源/派生索引分离；状态/文件/引用回归（vault/proposal/forget/asset/visual/index）在最终源码通过；新增恢复修复覆盖半写窗口。
- **BACKUP_CONSISTENCY / RESTORE_CORRECTNESS / FORGET_RESTORE_SAFETY**：10 场景 + 真实 SIGKILL + 5 recovery 单测 + Forget 复活扩展 + 权限/lease 回归。
- **MEMORY_CUTOVER / ROLLBACK / NO_DUAL_WRITE / NO_DOUBLE_RECALL / LEGACY_DATA_PRESERVATION**：单一路由 gate、fail-closed、真实 Desktop 切启/回滚/再启用、Legacy sentinel/配置/数据保留、CLI/能力测试。
- **KNOWLEDGE_QUALITY / ORGANIZER_REGRESSION / TOKEN_COST_EVIDENCE**：代码未改 + 确定性 124 corpus 7 gates + prompt cost + 真实 4 样本 smoke + 继承 124×3/lifecycle A/B + 账本/Desktop 用量展示。
- **SCALE_10K / WATCHER_AND_RECONCILE**：最终 Release 1k/5k/10k 正确性与性能；Watcher 回归；index rebuild；20k 仅历史 raised/默认截断披露。
- **REAL_PROVIDER / REAL_DESKTOP / REAL_TUI_PTY / OBSIDIAN_COMPATIBILITY**：最终候选构建真实 Electron+DeepSeek R51/R3/R4/R4.1、TUI PTY、Obsidian 1.9.12；`page_errors=[]`。
- **CODING_AGENT_REGRESSION / LEGACY_MEMORY_REGRESSION / ARCHITECTURE_GATE**：`leveler-agent --lib` 788、Legacy/Memory 回归、TUI、Desktop unit、workspace check、clippy 0、arch PASS、schema golden。
- **PHASE6 / FULL_100_10_AB**：用户暂缓/未运行，不计 PASS。

## 七、最终本地集成、身份与清理

| 项 | 结果 |
| --- | --- |
| LOCAL_MAIN_INTEGRATION | **PASS** — local main 从 `7cd626aa` Fast-Forward 到 `a27acb62`（tree `c3fec596`）；并行 UI V1 未提交改动无交集且保留 |
| FINAL_MAIN_VALIDATION | **PASS** — `a27acb62` 干净 Worktree 复验 arch / workspace check / clippy 0 / schema 3/3 / MindSpace 137 / App 68+26 / CLI 17 / 真实 Provider 4 样本 100% |
| 最终 Release 二进制 | `1.0.30 (a27acb6220ea)`，`107523312` bytes，SHA-256 `083493b997ccab5a86f11a6206285265b8f251ba019a704012d936483126d43f`（clean `cargo build --release --locked -p leveler-cli`） |
| R5_FINAL_CLEANUP | **PASS** — 已删失败/重复证据日志、R5 Final Worktree、已合入分支、`/tmp` 临时脚本/日志与临时 Release 副本目录；无验收进程残留；保留 `docs/dev/mindspace-r5-final/` 与失败证据副本 |
| 禁止动作 | 未 push / tag / release / 替换 `/opt/homebrew/bin/leveler`；未触碰用户真实 Vault 与并行 UI V1 |

详见 `final-main-validation.md` 与 `evidence/final-main-validation/`。