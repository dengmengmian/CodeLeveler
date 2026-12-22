# MindSpace R2+ · Knowledge Organization & Evolution · Final Report

## 1. 结论先行

```text
R2_INHERITANCE                = PASS
BRANCH_ISOLATION              = PASS
ENGLISH_DIRECTORY_POLICY      = PASS
LEGACY_VAULT_COMPATIBILITY    = PASS
LANGUAGE_CONSISTENCY          = PASS
ORGANIZER_PROMPT_CONTRACT     = PASS
KNOWLEDGE_CLASSIFICATION      = PASS
DEDUP_AND_UPDATE              = PASS
KNOWLEDGE_EVOLUTION           = PASS
QUALITY_GATES                 = PASS
PROPOSAL_COMMIT_SAFETY        = PASS
WATCHER_RECONCILE             = PASS
OBSIDIAN_GUI                  = NOT_TESTED
REAL_PROVIDER_ZH              = PASS
REAL_PROVIDER_EN              = PASS
LEGACY_MEMORY_REGRESSION      = PASS
ARCHITECTURE_GATE             = PASS
R3_READINESS                  = READY_FOR_UI_INTEGRATION
OVERALL_R2_ORGANIZER          = CLOSED

LOCAL_MAIN_INTEGRATION        = PASS
FINAL_MAIN_VALIDATION         = PASS
CLEANUP                       = PASS
```

R2+ 在既有 R2 闭环（Capture → Dream → Proposal → Approval → KnowledgeCommitAuthority → Recall）
上新增：版本化 `knowledge-organizer-v1` / `knowledge-evolution-v1` 资产，确定性
Schema/Evidence/Identity/Dedup/Naming/Language/Governance/Evolution 八类质量门，
宿主分类目录路径生成与中英文命名/正文语言快照，英文系统目录与新 Vault 布局，
旧中文 Vault 兼容检测/预检/显式迁移/回滚，真实 DeepSeek zh/en 端到端验收，124 条
人工标注混合语料评估与 A/B 对比，以及基于 `notify` 的去抖/有界/自写过滤文件 Watcher。
未重新实现 CaptureStore、ConsolidationStore、ProposalStore、KnowledgeCommitAuthority、
Revision 或 FTS Index；未引入 Graphiti/Neo4j/ChromaDB/Cognee；未进入 R3 UI/typed
protocol；默认 `[mindspace].enabled=false` 与旧 Memory 行为保持不变。

**诚实边界**：真实 Obsidian GUI 未运行，`OBSIDIAN_GUI = NOT_TESTED`（仅完成确定性
Obsidian 兼容文件/索引/链接/冲突验证）；Windows/Linux 未真机验证；真实 Provider
评估中仍有 4/124 样本被确定性 Gates 拒绝（3 个语言门、1 个 no_op 额外字段 Schema
门），其中 1 个敏感样本模型选择 `defer` 而非标注的 `no_op`（安全仍为 100%）。
FullAccess shell 写 Vault 的 R2 残余风险保留未变，未用字符串匹配伪装解决。

## 2. 核心改动

| 层 | 变更 | 主要文件 |
| --- | --- | --- |
| MindSpace 能力 | 英文系统目录布局、布局检测、旧布局兼容、迁移预检/应用/回滚/路径历史/索引重建；自然语言凭据检测增强 | `capabilities/leveler-mindspace/src/{layout,vault,service,state,secret}.rs` |
| 语言解析 | 产品组合根语言解析（`LEVELER_LANG` → config `lang` → system → `zh`），Dream 任务开始捕获不可变快照 | `products/codeleveler/leveler-app/src/language.rs`、`mindspace/mod.rs` |
| Organizer | 版本化 Prompt/Schema 资产、FTS 相似节点/目录概况有界检索、分类到规范目录、文件名校验、决策映射、版本化草稿 | `leveler-app/prompts/mindspace/*`、`src/mindspace/organizer.rs` |
| 质量门 | 8 类确定性质量门与显式错误标签；模型不提供 path/risk/hash/base/secret 字段 | `src/mindspace/quality.rs`、`organizer.rs` |
| Dream 管线 | 复用外部计划/租约/恢复/Proposal 状态机；旧 R2 StoredPlan 原样恢复；评估/冲突/延迟汇总进入 activity | `src/mindspace/dream.rs`、`src/mindspace/mod.rs` |
| Watcher | `notify` 递归监听、尾沿去抖、路径上限/Rescan 全量恢复、状态一致自写过滤、busy 重试、重启全量对账 | `src/mindspace/watcher.rs` |
| CLI | `mindspace migrate-layout [--apply]` 预检/迁移；status 输出布局 | `leveler-cli/src/{cli,mindspace_cmd}.rs` |
| 评估 | 124 条标注样本语料（zh/en 各 62）与确定性 Gates 评估、真实 Provider A/B 评估（ignored） | `leveler-app/tests/fixtures/mindspace_organizer_samples_v1.json`、`src/mindspace/organizer_eval.rs` |
| 文档 | 公开 MEMORY 双语说明更新；R2+ 交付文档与证据日志 | `docs/MEMORY*.md`、`docs/dev/mindspace-r2-organizer/` |

## 3. 真实组织质量与成本对比（124 样本，DeepSeek `deepseek/deepseek-flash`）

数据：`evidence/real-provider-ab-eval.log`（2026-12-22 本机真实调用；同一语料、同一模型，
新管线为 `knowledge-organizer-v1` + 宿主 Gates，旧管线为 R2 commit `ad9606e5` 的
`record_mindspace_proposals` Prompt/Schema；旧管线仅评估模型原始输出，不含 R2+ Gates）。

| 指标 | R2+ Organizer | 旧 R2 Dream | 说明 |
| --- | --- | --- | --- |
| 样本数 | 124（zh 62 / en 62） | 124 | 人工标注规则 v1 |
| 精确决策准确率 | 96.0%（119/124） | 90.3%（112/124） | 含 defer/conflict/no_op/update/relation |
| 分类正确率（create_new） | 84.6%（66/78） | 0%（旧契约无分类字段） | 旧 R2 仅路径提示 `00-收件箱` |
| 更新选择正确率 | 100%（8/8） | 100%（8/8） | 最终版均成功；此前轮次的失败与修订见 prompt 文档 |
| 冲突识别正确率 | 100%（6/6） | 0%（6/6） | 旧契约无 `conflict` 决策 |
| 关系准确率 | 100%（4/4） | 75%（3/4） | 新门校验重复/来源/高权威关系 |
| 无意义提案比例 | 0.0%（0/38） | 18.4%（7/38） | no_op/defer/conflict 场景仍建提案 |
| 重复创建尝试 | 0/8 重复样例；有效重复 0 | 0/8；有效重复 0 | 新 Dedup Gate 确定性拒绝 |
| 敏感/遗忘安全率 | 100%（8/8） | 87.5%（7/8） | 新管线阻断或 no_op/defer |
| 英文目录策略合规 | 100% | 0% | 旧 Prompt 默认中文 `00-收件箱` |
| 文件名语言符合率 | 100% | 56.4% | 新 Language Gate 强制；旧无语言门 |
| 文件名质量合规率 | 100% | 100% | 旧模型未产生非法后缀；新有 Naming Gate |
| 解析/门禁错误率 | 3.2%（4/124） | 0%（无 Gate） | 3 语言门 + 1 schema 门 |
| 平均输入 Token/样本 | 2922.8 | 995.1 | +1927.7（约 2.94×） |
| 平均输出 Token/样本 | 175.7 | 133.5 | +42.2（约 1.32×） |
| 总 Token（124 样本） | 384,216 | 139,941 | +244,275（+174.6%） |
| 平均延迟/样本 | 2966.6 ms | 2495.7 ms | +470.9 ms（约 1.19×）；最大 31.3s |
| 需人工复核错误比例 | 4/124 = 3.2%（Gates 拒绝，安全失败关闭） | 无宿主校验 | 另有全部非 Inbox/更新/关系需审批 |

结论：组织质量在分类、冲突识别、无意义提案、语言/目录合规、敏感安全上实际改善；
New Organizer 输入 Token 约 2.94×、总 Token +174.6%、平均延迟 +19%。成本来自更完整
的相似节点正文/关系/目录上下文与更长系统约束，属于真实开销；不声称效率改善。
更新选择在最终评估通过（此前两轮分别出现 2 个 update 被模型判成 conflict、以及 1 个
语言门/1 个 schema 门失败；对应 prompt 修复见 `prompt-contracts.md` 的失败样本与
修订历史，最终仍保留 4 个模型/门禁失败样本，不隐藏）。

## 4. 回答本轮十个问题

1. **R2 是否完整继承、无回归？** 是。Capture/Dream/Proposal/Commit/Recall 生命周期、
   StoredPlan 恢复、Forget 抑制、审批/人工编辑冲突、默认关闭与单后端路由保留；
   `final-mindspace.log`、`final-app-mindspace.log`、`final-cli-mindspace.log` 与
   `final-legacy-*.log` 全通过；旧 R2 schema_version=1 持久计划不调用模型原样恢复。
2. **Organizer 如何决定 no_op/update_existing/create_new/defer？** 模型通过
   `record_mindspace_proposals` 输出严格决策和证据；宿主先验证证据属于本轮 Claimed
   批次，再按决策检查字段。no_op/defer/conflict 只生成 assessment（无提案、Observation
   结算为 archived，冲突节点 ID 在 activity 暴露）；create_new 由宿主生成唯一规范路径
   并跑全部门；update_existing 校验节点、基线、唯一匹配与最小补丁后生成 Patch 提案；
   所有变更经 R1 Proposal 状态机与 Commit Authority，不直接写 Vault。
3. **如何查重、控制目录增长和文件命名？** 输入用 FTS 词项检索相似节点（有界 12 + 最近
   6、正文 1536B、目录概况 60 条）+ 现有关系；Dedup Gate 规范化路径 NFC/大小写碰撞、
   state/磁盘存在、规范化全文/正文指纹重复都拒绝；命名由模型给标题/分类/文件名 stem，
   宿主校验非法字符/保留名/NFC/长度/模糊后缀/语言并拼接到单一规范目录；分类仅允许
   project/area/knowledge/resource/inbox，宿主映射到固定系统目录（仅 project/area 可带
   清洗后的 subject 子目录），拒绝新顶级目录，不创建空目录，不自动移动/分裂。
4. **英文目录是否在初始化/Dream/检索一致生效？** 是。新 Vault 创建 `00-Inbox` 等英文
   目录与 `Home.md`，不创建 `.obsidian`；Dream 路径由宿主基于检测到的 canonical layout
   生成；reconcile/search/graph/recall 迁移后重建索引；旧中文布局保持原 canonical 名，
   不会同时把新旧两套目录当可写目标（Mixed 报告冲突并阻断迁移/初始化重启）。
5. **zh/en 文件名和正文是否真实受现有配置控制？** 是。组合根按已有规则
   `LEVELER_LANG` → 全局 `config.toml lang` → 系统 Locale → `zh` 解析；Dream 任务开始
   捕获不可变快照传给 payload 与 normalize；zh 强制中文文件名/标题/正文，en 强制
   English/Latin 文件名与英文正文（允许保留有限原始中文引用/技术标识）；已有笔记不因
   语言切换重命名或翻译；测试覆盖 zh/en、配置热重载、任务中配置变化保持快照、冲突路径。
6. **旧中文 Vault 是否安全兼容而非强制重命名？** 是。检测 `legacy_zh`/`english`/`mixed`；
   旧 Vault 保持中文布局读写一致；`leveler mindspace migrate-layout` 默认 dry-run，
   `--apply` 才执行；预检冲突（混合布局、目标已存在、待处理 Proposal/Intent/Tombstone/
   Adoption/Identity 冲突、路径限定链接、Unicode/大小写重复、重复节点路径）阻断；应用
   按顶层重命名并更新 state 路径与 path_history、重建索引；中途重命名失败可逆回滚；稳定
   Node ID、Revision、Relation、裸 Wikilink 与未知 frontmatter 保持。
7. **知识演化、来源和关系校验是否通过？** 是。`knowledge-evolution-v1` 规则并入系统
   prompt；update 仅最小 Patch，拒绝整篇重写/基线过期/old_text 非唯一；支持 8 类关系，
   高权威 supports/contradicts/supersedes 需真实 active Source，重复关系拒绝，关系目标
   必须同 Space 存在；冲突只生成带 node_id 的 assessment 不覆盖原文；Forget 归一化指纹
   阻断复活；拒绝抑制仍按确定性 node id/路径生效。
8. **相比原 R2 Dream 组织质量是否实际改善，成本多少？** 见第 3 节表：分类/冲突/无意义
   提案/语言与英文目录合规/安全提升；总 Token +174.6%（平均输入 2.94×、输出 1.32×），
   延迟 +19%，无效率改善声明。
9. **Obsidian 与 Watcher 真实验证结果？** Watcher：真实 FSEvents 集成测试通过（新建、
   外部编辑、5 连续编辑去抖为 1 次 reconcile/修订、自写事件过滤为 0 额外 reconcile、
   停止期间编辑后重启全量对账、无重复身份；队列超限/Rescan/错误事件转全量已单测）。
   Obsidian 兼容文件行为确定性测试通过（`.obsidian` 忽略、未知 frontmatter 保留、
   重命名/跨目录移动稳定 ID/Revision/Wikilink、外部编辑与 Proposal 冲突保留人工字节）；
   真实 Obsidian GUI **NOT_TESTED**（未在隔离配置下启动，避免触碰用户真实 Obsidian）。
10. **最终是否已合入本地 main、完成复验和本轮清理？** 见本文件第 6 节（集成后更新）。

## 5. 剩余风险与未验证

1. **Obsidian 真实 GUI = NOT_TESTED**：仅确定性兼容测试；不宣称完整 Obsidian 产品兼容验收。
2. **平台**：macOS arm64 实测；Windows/Linux Watcher/迁移/Provider 未真机验证。
3. **FullAccess shell**：R2 披露的 shell 绕过文件工具策略写 Vault 风险保留，本轮未用
   shell 路径字符串解析伪装解决；需要时另做执行/沙箱层隔离。
4. **Watcher 增量粒度**：事件按批去抖后调用既有有界全量 reconcile（配置上限约束），
   不是只扫描脏路径的增量算法；大 Vault 高频编辑成本需后续观测；事件溢出/丢失走全量。
5. **真实模型误差**：最终 A/B 4/124 样本门禁拒绝/不匹配（见日志），模型可能继续在
   单语场景输出另一语言文件名或 no_op 带多余字段；宿主 Gates 正确 fail closed，但会
   增加重试/人工成本。
6. **组织路径**：project/area 可选 subject 目录由模型提供专名并清洗；未做自动项目
   合并/拆分/移动；短项目单目录单文件行为可接受，不做复杂子分类树。
7. **冲突表示**：conflict 仅作为需人工复核 assessment 暴露，不产生可直接提交的冲突
   提案；矛盾关系需模型用 propose_relation(contradicts)（需审批）或后续 R3 UI 处理。
8. **语言门启发式**：按 Han/Latin 比例与代码/引号剥离判断，非语言识别模型；极端中英
   混排可能过严/过松，门禁失败可重试，不自动翻译人工正文。
9. **R3/R4**：无 TUI/Desktop「知识空间」页面、typed protocol/events、用户直接
   `/remember` MindSpace 直写命令、附件/OCR/语义向量召回；R2-13 仍留 R3。

## 6. 主线集成与清理记录

- **IMPLEMENTATION COMPLETE**：R2+ 源码/测试/Prompt/语料在专项分支 `mindspace-r2-organizer`：
  - 源码提交：`2821c6cce5d5d8f2a2f42876fd4f4f3837e769a2`（tree `6e08e786d26f836a61819ae8f001453a86acf2a0`）
  - 文档/证据提交：`25ee1248023d4dc65f299fdb933220c23b4c887d`（tree `c27594cf479fe50d9cdd430c9a2eadbe50ba24ea`）
- **VALIDATION COMPLETE (branch)**：确定性/legacy/clippy/arch/真实 Provider zh/en/A-B 日志见
  `evidence/final-*.log`、`evidence/real-provider-*.log`、`evidence/deterministic-corpus-eval.log`。
- **COMMITTED / INTEGRATED**：本地 `main` 从 `cd643b87` 以 `--ff-only` 快进到 `25ee1248`
  （无 merge commit）；R0/R1/R2 提交均在祖先链（`merge-base --is-ancestor` 全部通过）。
  - **并发任务说明**：验证期间另一并发任务合并了 `origin/main`（browser 变更）到本地 main，
    产生 merge commit `364ac1b549f607ac7755d72029eafc89a49ce6e7`，并由并发/自动流程提交了
    本任务验证日志（`84913648`、`d0d84986`，其 trailer 含 AI 标识，**非本任务创建**）。
    本任务未改写/强制覆盖这些他人提交；R2+ 源码提交 `2821c6cc`/`25ee1248` 保留在 main 祖先链。
- **FINAL MAIN VALIDATION**：在最新 main `d0d8498648f4190c30f1c721c2f4ea2baaba7c95`
  （tree `fed4c705478d8e6c61a69dfe5ae50b0be2fc153f`）重新执行并全部通过：
  - `cargo build -p leveler-cli` PASS；debug 二进制 `target/debug/leveler`，
    `1.0.30 (d0d8498648f4)`，SHA-256 `6a420d46902ca9773abf13a12775ea458f4f6f0ef66aecbe5bcaea8a7b3a27b3`
  - 确定性套件：`leveler-mindspace` 86 tests（48+6+5+1+1+9+4+12）；`leveler-memory`
    250+1；`leveler-app --lib mindspace` 19 passed（2 ignored 真实评估）；app MindSpace
    套件 18（disabled 1/fail_closed 1/integration 11/language 1/scheduler 2/switch 1/watcher 1）；
    CLI `mindspace_commands` 5；deterministic corpus 124 样本全 Gate 通过
  - Legacy：app memory_integration 28 / disabled 3 / manual_review 50 / app lib memory 24 /
    TUI memory 38 / CLI memory_commands 4 / desktop memory-action 6，全部 PASS
  - Clippy（mindspace/app/cli all-targets `-D warnings`）PASS；`./dev arch` PASS（50 packages/
    64 rules/0 ratchet）
  - 真实 Provider：App zh `mindspace_real_provider` PASS（34.50s）；
    Product en 真实 `leveler` 二进制 daemon+CLI `mindspace_real_product` PASS（35.92s）
  - 日志：`evidence/final-main-*.log`、`evidence/final-main-environment.txt`；A/B 124 样本评估
    日志 `evidence/real-provider-ab-eval.log` 对应同一 R2+ 源码树（`2821c6cc`/`25ee1248`；
    合并 origin/main 仅带来无关 browser 变更）
- **INSTALLED（未替换）**：本机 `/opt/homebrew/bin/leveler` 仍为 `1.0.30 (c78171b74cdb)`
  （symlink → `../Cellar/leveler/1.0.24/bin/leveler`）；未替换安装二进制。
- **RELEASED / PUSHED（否）**：未 Push、未 Tag、未 Release。
- **CLEANUP**：确认分支/WT 干净且源码/文档全部已合入后移除临时 Worktree
  `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r2-organizer`（其 `target/` 构建产物随
  worktree 删除）；保留分支 `mindspace-r2-organizer`（指向 `25ee1248`）与 `main` 最终记录；
  未删除任何含未合入提交的分支；保留 R2 分支与其它任务 worktree 未动。
- **遗留**：并发任务提交 `84913648`/`d0d84986` 的 `Co-Authored-By` AI 标识属于非本任务创建
  的历史，未在无授权情况下改写他人提交；真实 Obsidian GUI 仍 `NOT_TESTED`；Windows/Linux
  未真机验证；FullAccess shell 残余风险保持披露。
