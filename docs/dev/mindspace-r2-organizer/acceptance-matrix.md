# R2+ Acceptance Matrix

基线：`main = cd643b87dcba90160c99190ca20e44e4f0a82612`（完整包含 R0/R1/R2；
R1 `8380b4f2`、R2 实现 `5b148f20`、R2 docs `cd643b87` 均已用
`git merge-base --is-ancestor` 验证）。分支：`mindspace-r2-organizer`，worktree：
`/Users/mengmian/Develop/app/CodeLeveler-mindspace-r2-organizer`。

## 1. 本轮要求与证据

| 要求 | 结果 | 证据 |
| --- | --- | --- |
| R2+.0 继承基线 | PASS | `evidence/environment.txt`、`evidence/baseline-*.log`、`evidence/final-memory.log`、`evidence/final-mindspace.log` |
| R2+.1 英文目录统一 + 消费者更新 + 旧 Vault 兼容 | PASS | `layout.rs`/`vault.rs`/`service.rs`；`layout-compatibility` 5 项；CLI `migrate-layout` 测试；旧布局读写/检索/迁移保真/回滚；`directory-language-policy.md`、`vault-compatibility.md` |
| R2+.2 文件名/正文语言配置 | PASS | `language.rs` 解析与单测；`mindspace_language` 真实 App+Mock 集成（zh/en、热重载、任务快照、旧笔记不变）；真实 App zh + Product en；未新增 `mindspace.language` |
| R2+.3 Knowledge Organizer + 分类/命名/路径 | PASS | 版本化 prompt/schema；`organizer.rs`；124 样本确定性评估；真实 A/B 分类 84.6%、英文目录 100%、文件名语言 100%；无空目录/新顶级目录 |
| R2+.4 Knowledge Evolution + 去重/关系/冲突 | PASS | `knowledge-evolution-v1`；Dedup/Evolution Gates；update/conflict/relation 真实 A/B 100%；拒绝抑制/Forget 防复活测试；`evolution-and-dedup.md` |
| R2+.5 八类质量门 | PASS | `quality.rs` + `organizer.rs`；8 类 gate 显式标签；确定性语料覆盖所有 Gates；`quality-gates.md` |
| R2+.6 Dream 接入/持久计划/成本 | PASS | 复用既有 `record_mindspace_proposals` 工具链路与 Consolidation external plan；旧 schema_version=1 恢复不调模型；payload/normalize 有界；A/B Token/延迟记录；未新增 Dream Queue；无自动 commit |
| R2+.7 Watcher + Obsidian 验证 | PASS（Obsidian GUI NOT_TESTED） | `watcher.rs` + 单测 + `mindspace_watcher` 真实事件测试；`obsidian_compat` 确定性测试；真实 Obsidian GUI 未运行 |
| 100+ 标注混合样本评估 + A/B | PASS | 124 样本（zh/en 62/62，17 场景）；`deterministic-corpus-eval.log`；`real-provider-ab-eval.log`；失败样本与修复历史保留 |
| 真实 Provider zh/en | PASS | `real-provider-app-zh.log`（App zh PASS）+ `real-provider-product-en.log`（真实二进制 daemon+CLI en PASS）+ A/B 双语料 |
| 保留 R2 边界/单后端/默认关闭 | PASS | `mindspace_disabled`/`mindspace_fail_closed`/`mindspace_switch`；R2 集成 11 项；未进入 R3 UI/typed protocol；未替换安装二进制/未 push |
| Legacy Memory 回归 | PASS | `final-memory.log`、`final-legacy-*.log`、`final-desktop-memory.log` |
| 架构门禁/Clippy | PASS | `final-arch.log`（50 packages/64 rules/0 ratchet）；`final-clippy.log` |

## 2. 最终 Gate

| Gate | 结果 | 说明/证据 |
| --- | --- | --- |
| R2_INHERITANCE | PASS | R1/R2 提交祖先验证；R2 确定性套件、真实 zh/en 验收通过；旧持久计划兼容 |
| BRANCH_ISOLATION | PASS | 独立分支 `mindspace-r2-organizer` 与 worktree；不触碰 main 用户数据/真实 Vault；不 push/tag/release/替换安装 |
| ENGLISH_DIRECTORY_POLICY | PASS | 新 Vault 英文 7 目录+Home；Organizer 规范目录；R2 集成/真实验收路径断言 |
| LEGACY_VAULT_COMPATIBILITY | PASS | LegacyZh 检测/保持/兼容；Mixed 拒绝；显式 dry-run/apply/冲突/回滚；身份/Revision/关系/Wikilink 保持 |
| LANGUAGE_CONSISTENCY | PASS | `LEVELER_LANG`>config>system>zh；任务不可变快照；zh/en 真实生成；已有笔记不重命名/翻译 |
| ORGANIZER_PROMPT_CONTRACT | PASS | 版本化 `knowledge-organizer-v1`/`knowledge-evolution-v1`/schema；严格字段；工具复用；持久 prompt_version |
| KNOWLEDGE_CLASSIFICATION | PASS（真实模型 84.6%） | Host category→canonical dir 100%；真实模型分类 66/78，失败均被 Gate 或评测记录 |
| DEDUP_AND_UPDATE | PASS | Dedup Gate 路径/内容/磁盘冲突；update 最小补丁/基线/唯一匹配/整篇拒绝；真实 update 100%，确定性 8 样本 commit |
| KNOWLEDGE_EVOLUTION | PASS | conflict/no_op/defer/关系/防复活/拒绝抑制；真实 conflict 100%、relation 100%、无意义提案 0% |
| QUALITY_GATES | PASS | Schema/Evidence/Identity/Dedup/Naming/Language/Governance/Evolution 确定性执行，模型不可自报 |
| PROPOSAL_COMMIT_SAFETY | PASS | 模型无 path/risk/hash/base；仅 Proposal/Commit Authority 写 Vault；低风险仅 Inbox Approved 仍需显式 commit；人工编辑冲突不覆盖；秘密拒绝 |
| WATCHER_RECONCILE | PASS | notify 事件、去抖、路径上限/Rescan/错误全量、自写过滤、busy 重试、重启全量；真实事件测试通过；增量=批后 canonical reconcile（见风险） |
| OBSIDIAN_GUI | NOT_TESTED | 未启动隔离真实 Obsidian GUI；确定性 Obsidian 兼容测试通过，不冒充 GUI 验收 |
| REAL_PROVIDER_ZH | PASS | App 真实 DeepSeek zh 闭环；A/B zh 62 样本；日志保留 |
| REAL_PROVIDER_EN | PASS | 真实二进制 Product en 闭环（环境覆盖 config）；A/B en 62 样本；日志保留 |
| LEGACY_MEMORY_REGRESSION | PASS | memory crate/app/TUI/CLI/manual_review/desktop 全通过 |
| ARCHITECTURE_GATE | PASS | `./dev arch` PASS；MindSpace 仍只依赖 leveler-memory；运行时/Coding Domain 不依赖 MindSpace |
| R3_READINESS | READY | 接口就绪，R3 UI/typed command 未实现（`r3-readiness-update.md`） |
| OVERALL_R2_ORGANIZER | CLOSED | 所有必测 Gate 成立；OBSIDIAN_GUI NOT_TESTED 与平台/残余风险明确披露；不宣称 R3/R4 或 Obsidian GUI |

## 3. 集成/最终验证/清理

| Gate | 结果 | 证据/说明 |
| --- | --- | --- |
| `LOCAL_MAIN_INTEGRATION` | PASS | 分支 `mindspace-r2-organizer`（`2821c6cc` 源码 + `25ee1248` 文档）以 `--ff-only` 合入本地 main（`cd643b87 → 25ee1248`）；R0/R1/R2 均在祖先链。随后并发任务合并 `origin/main`（`364ac1b5`）并产生日志提交 `84913648`/`d0d84986`（非本任务创建，未改写）。 |
| `FINAL_MAIN_VALIDATION` | PASS | 在最新 main `d0d8498648f4190c30f1c721c2f4ea2baaba7c95` / tree `fed4c705...` 重跑 build/tests/clippy/arch/legacy/真实 Provider zh/en；日志 `evidence/final-main-*.log`、`evidence/final-main-environment.txt`；二进制 `1.0.30 (d0d8498648f4)` SHA-256 `6a420d46...`（`target/debug/leveler`），未替换安装二进制。 |
| `CLEANUP` | PASS | 源码与文档全部合入 main 后移除临时 Worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r2-organizer`；保留分支 `mindspace-r2-organizer`；无未归属源码修改；未 push/tag/release；未操作其他 worktree/其他任务提交。 |

补充：并发任务提交 `84913648`/`d0d84986` 带 AI `Co-Authored-By` trailer，非本任务创建且
受“不得覆盖其他任务 main 提交”约束未改写；在最终交接中明确披露。真实 Obsidian GUI 仍
`NOT_TESTED`，不因其它确定性测试通过而改为 PASS。
