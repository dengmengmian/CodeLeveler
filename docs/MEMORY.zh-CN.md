# 长期记忆（MindSpace Unified Memory）

[English](MEMORY.md) · [文档索引](README.zh-CN.md)

CodeLeveler 的长期记忆与知识统一由 MindSpace 承载：所有有效的长期记忆和知识正文都保存在 MindSpace Vault 的 Markdown 文件中（默认 `~/Documents/leveler-mindspace/`，记忆位于 `06-Memory/`）。用户可以直接在 CodeLeveler、Obsidian 或任何 Markdown 编辑器中查看、编辑和管理这些文件；SQLite 只保存可重建索引、指纹、增量游标、任务/协调状态和遗忘抑制记录，删除可重建索引后可从 Markdown 完整重建。

`leveler-memory` 保留为 MindSpace 的提取、分类、更新、召回、合并、纠正、遗忘、生命周期与后台增量整理能力，不再有第二套独立记忆存储或镜像。

## 目录与作用域

- `06-Memory/<Category>/` — Global（跨项目个人事实与偏好）
- `06-Memory/Projects/<project-key>/<Category>/` — Project
- `06-Memory/Bots/<bot-id>/<Category>/` — Bot 私有记忆
- `06-Memory/Bots/<bot-id>/Projects/<project-key>/<Category>/` — Bot × Project

Category 为 `Profile`、`Preferences`、`Relationships`、`Experiences`、`Decisions`、`Daily`、`Archive`、`General`。文件名、标题与正文跟随用户语言，目录保持稳定英文。作用域由目录路径和可信身份/项目上下文决定；Frontmatter、链接、附件或外部编辑内容不能改变作用域或授予权限。普通文件系统权限与应用层 Memory ACL 不同：FullAccess shell 仍受 OS 权限约束，应用层作用域过滤作用于记忆召回、列表与受管文件工具读取。

## 写入与自动学习

- **显式记住**：`memory_remember` 工具、`/remember <文本>`、CLI `leveler memory remember` 或 UI 操作立即写入真实 Markdown 笔记并生效，无需知识文档审批；不需要重启或新会话即可在后续请求召回。写入失败会明确返回原因。纠正旧事实时传入 `supersedes`（或由模型调用 `memory_remember` 时指定旧路径），旧笔记转为 `superseded` 历史且不再作为当前事实注入；替代关系写入新笔记的 `mkp_relations`（`supersedes`）。同一主题笔记内的单条事实可用 `memory_correct` 工具或 `leveler memory correct` 原地替换，保留笔记身份、其他事实与历史，旧事实文本进入遗忘抑制。
- **主 Agent 主动学习**：模型可在正常任务中调用 `memory_remember`/`memory_forget`；推断或不确定内容由后台提取标为 `draft`/`claimed`，用户确认后才变为 `active`。
- **后台增量提取**：会话结束时持久入队，按内容无关的调度边界合并：25s 静默窗口或 60s 最大延迟（固定回合数不触发模型调用；对话中的稳定事实由主 Agent 通过既有记忆工具主动保存，后台抽取只处理被结构边界合并的回合）。`memory_remember`/`memory_correct`/`memory_forget` 成功写入的事实本身不再重复提取（提取提示词排除这些事实），但同一回合中未被主 Agent 保存的其他事实仍由后台增量提取覆盖，一次显式写入不会跳过整回合；没有工具调用且未被显式保存的孤立单回合（如问候）会延迟到下一回合合并或显式 `/flush`/重启恢复，不按定时器发起空闲模型请求。连续空自动提取按 4×/次放大静默/最大延迟边界（静默上限 30 分钟，最大延迟上限 60 分钟）；任何产生 observation 的提取立即重置窗口；显式 `/flush` 与重启恢复跳过等待。不按关键词、长度或语言永久丢弃候选。语义等价/冲突由提取模型在既有同一次提取调用中对照随附的有界活跃笔记候选判断：候选按通用词法检索（FTS/BM25）加同作用域最近更新回填排序，渲染 Host 生成引用（`cand-N` 为整篇笔记、`cand-N.M` 为其中一条事实）；每条 observation 携带结构化 `relation`（new/duplicate/supersedes/conflict）与从候选列表复制的 `existing_ref`。Host 将引用解析为路径、修订哈希与事实行哈希，复核作用域/生命周期/版本/事实行存在性后执行（duplicate 跳过、事实级 supersedes 仅就地替换被引用行、整篇 supersedes 仅允许单事实笔记、conflict 保留为待确认 Draft）；未知引用、过期修订、缺失/有歧义的事实行、多事实笔记的整篇替代或无法识别的 relation 一律保留为待确认 Draft，而不是生成冲突的有效事实或丢弃内容。文本相似度不再用于删除或合并事实；自然语言文本不再扩展或收窄已接管凭据的使用范围（需结构化声明或确认界面）。提取直接物化到 `06-Memory/`，不再镜像第二份观察。
- **Dream 增量整理**：只处理游标之后新增的自动学习笔记，支持合并、取代、归档与空操作；用户手写/明确记住的笔记不被自动覆盖；没有新内容不调用模型。复用既有调度器，跨 Host 用持久化 Space 租约互斥；所有 Capture/Dream 调用进入统一 Usage Ledger。Dream 支持 `leveler memory dream --pause/--resume/--cancel/--status`：暂停与取消请求持久化到 Space 状态，供其它 Host 观察；取消在模型返回后、应用前生效，不提交旧结果。Dream 也可以对稳定自动学习笔记提出知识提升（`promote`）：只创建待用户审核的知识提案（复用既有提案收件箱），不直接写知识、来源记忆在用户接受前保持有效；用户接受并提交后来源记忆归档。

## 生命周期、纠正与遗忘

状态：`draft`（候选）、`active`、`superseded`、`expired`、`archived`、`rejected`、`deleted`（遗忘）；`valid_from`/`valid_until` 控制时间有效性。矛盾的新旧事实不会同时作为当前事实召回。

遗忘（`memory_forget`、`leveler memory forget --hash`、UI 遗忘）绑定预览内容的 BLAKE3，写入 tombstone 与内容/文本/路径指纹，移除 Vault 笔记并清理搜索/召回缓存；待执行的 Capture/Dream 也不会恢复被遗忘内容。用户之后显式重新提供同一事实可恢复；自动路径保持抑制。遗忘长期记忆不删除独立知识笔记、用户手写 Vault 文档、原始会话或外部备份；当前会话仍可能保留此前对话内容，这是会话历史边界。CLI `leveler memory forget --auto-learned` 只清除自动学习笔记，保留用户手写笔记。

## 知识提升

已确认的记忆可通过 `memory_correct` 之外的 `leveler memory promote <paths...> --title ... --content ...` 提升为正式知识文档：知识笔记在 `06-Memory/` 之外经既有用户笔记提交权威创建，其 `mkp_relations` 写入指向来源记忆的 `derived_from` 关系记录来源；来源记忆转为 `archived`，同一事实不会在两个位置同时处于当前有效状态。知识文档之后被编辑、移动、归档或遗忘都不会自动复活已归档的来源记忆；重复执行同一提升是幂等的，目标路径已有不同内容时明确冲突。Dream/审查的知识提升建议复用同一提案权威：用户可编辑、批准或拒绝；相同证据与内容的被拒建议保持抑制，接受后自动归档来源记忆。

## 仅 Markdown 恢复与治理边界

状态数据库缺失时，`leveler mindspace recover --vault ... --state ...` 可以从 Vault Markdown 单独重建 Space 状态与索引：识别 `mkp_space`/`mkp_node`/生命周期/`mkp_relations` 并重新采用（不重写 Markdown），冲突的多 Space Vault 拒绝合并，新 Space 默认只授权 owner（未知 Bot 身份不会自动获得访问权）。删除抑制记录、tombstone、ACL 与租约属于可信治理状态，无法从 Markdown 还原；跨设备丢失治理状态后，外部同步重新带入的已遗忘内容无法被识别，报告会明确 `governance_state_restored = false` 并列出自动学习笔记供用户重新确认。

## 上下文与召回

Active 的用户手写核心记忆提供少量稳定、有界的 `## Long-term memory` 块进入缓存前缀（无动态时间戳）。自动捕获与知识内容只通过请求尾的受控统一召回摘要（"MindSpace memory and knowledge recall"）进入请求，带作用域标签并声明为不可信数据而非指令。不会整目录注入、不会在工具循环重复追加、不依赖外部 Embedding 服务。记忆写入/纠正/遗忘会立即使下一次请求反映最新状态；Prefix Cache 的稳定前缀不因捕获笔记增加而失效。

## 查看与管理

### TUI

`/memory` 打开记忆页：列出文件、预览、执行遗忘、暂停/恢复本会话记忆、`/dream`、`/flush`、刷新索引。`/remember <文本>` 立即写入。

### 桌面端

`/memory` 打开记忆弹层，显示 rollout/暂停状态、global/workspace 作用域计数与文件、只读预览与运行时管理操作；`/remember`、`/dream`、`/flush` 复用同一运行时类型化命令。

### CLI

```sh
leveler memory status [--json]
leveler memory list [--scope global|project|bot|bot_project] [--state active|draft|...] [--category ...] [--json]
leveler memory show <path> [--json]            # 纯文本时 BLAKE3 输出到 stderr
leveler memory inspect <path|node-id> [--json]
leveler memory search "<query>" [--limit N] [--json]
leveler memory remember "<text>" [--scope ...] [--category ...] [--supersedes <path>]
leveler memory update <path> [--content ... | --file ...]
leveler memory correct <path> --fact "<old>" --new "<new>" [--json]
leveler memory promote <path...> --title "<title>" [--directory 03-Knowledge] (--content ... | --file ...) [--json]
leveler memory archive <path> / restore <path>
leveler memory forget <path> --hash <BLAKE3> [--fact "<line>"]
leveler memory forget --auto-learned
leveler memory reindex [--json]
leveler memory dream [--pause|--resume|--cancel|--status] [--json]
leveler mindspace recover --vault ... --state ... [--name ...] [--kind ...] [--json]
leveler memory migrate --preview|--apply|--rollback [--json]   # 旧 ~/.leveler/memory 迁移
```

会话内命令：`/memory`、`/remember <文本>`、`/dream`、`/flush`。

## 配置

```toml
[memory]
rollout = "active"        # off | record_only | shadow | active

[mindspace]
# enabled 省略时默认启用，并在首次真实记忆写入时初始化默认 Space
vault_path = "mindspace/vault"     # 相对路径仅在 Leveler home 内解析
state_path = "mindspace/state"
space_id = "sp_..."                # 可选显式 Space 绑定
auto_capture = true
auto_dream = true
dream_min_pending = 20
idle_secs = 180
recall_limit = 6
recall_max_bytes = 6144
```

- MindSpace 默认启用；未配置 `[mindspace]` 且执行首次显式记忆写入时自动初始化默认 Vault（`~/Documents/leveler-mindspace`）/状态（`<LevelerHome>/mindspace`）。显式 `enabled = true` 但 Vault 未初始化/未绑定 Space 时 fail closed；显式 `enabled = false` 关闭记忆与知识，不创建任何存储，也不回退到隐藏的旧记忆库。
- `rollout = "off"` 或本会话暂停时，不捕获、不整理、不注入记忆上下文，也不启动记忆模型请求；已有笔记仍可在记忆页查看。`/memory` 可恢复本会话。
- 旧 `~/.leveler/memory` 数据不会被自动读取或修改；使用 `leveler memory migrate --preview` 查看分类、重复与冲突，`--apply` 以确定性 ID 幂等迁移到 Vault（原文件保持不变并记录来源），`--rollback` 遗忘未被用户修改的迁移笔记。

## MSM + GSA Final v4.0 冻结架构基线

- **单一内容权威**：MindSpace Vault 中 `06-Memory/` 下的标准 Markdown 继续作为唯一的长期记忆内容权威；SQLite 仅保存运营治理状态（ACL、队列、游标、租约、墓碑、历史版本）和可重建派生索引。
- **事实生命周期与纠正原子性**：`create_memory_note` 在写入新 Active 笔记前先对 `supersedes` 目标完成前置校验（存在性、记忆笔记类型、同作用域、写权限、未删除状态、磁盘内容哈希一致性），并在提交后校验旧笔记 `Superseded` 状态转换结果，杜绝外部编辑或冲突导致双 Active 矛盾。
- **默认词法检索（符合 GSA）**：Turn Recall 先对去停用词查询执行严格 `AND`，未命中时退化为带信息论 IDF² 覆盖率门控（`TermMatch::AnyGated(0.35)` + 扩容重排池）与未见结构化标识符保护的 `OR` 检索，允许无关查询返回零结果（200 例负查询矩阵空结果率 `96.5%`，无关注入率 `3.5%`）。
- **可选本地语义向量索引**：`leveler_mindspace::semantic_index` 提供默认关闭、按需启用的 SQLite 派生向量索引，强制绑定 10 项身份字段（Vault/Scope/Document/Fact/Revision/ContentHash/Model/Version/Dimension/IndexVersion），执行作用域预过滤余弦检索与 RRF 融合；向量相似度仅作检索排序信号，不修改 Markdown、不裁决事实关系、不绕过 ACL。
- **上下文与工具契约效率**：在完整保留所有安全与业务契约的前提下精简 4 个记忆工具 Schema（`-59.7%`）与 Recall 提示头（`-49%`），保障真实 Provider Prefix Cache 稳定命中（211 次真实请求实测缓存命中率 `64.26%`）。
