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

- **显式记住**：`memory_remember` 工具、`/remember <文本>`、CLI `leveler memory remember` 或 UI 操作立即写入真实 Markdown 笔记并生效，无需知识文档审批；不需要重启或新会话即可在后续请求召回。写入失败会明确返回原因。纠正旧事实时传入 `supersedes`（或由模型调用 `memory_remember` 时指定旧路径），旧笔记转为 `superseded` 历史且不再作为当前事实注入。
- **主 Agent 主动学习**：模型可在正常任务中调用 `memory_remember`/`memory_forget`；推断或不确定内容由后台提取标为 `draft`/`claimed`，用户确认后才变为 `active`。
- **后台增量提取**：会话结束时持久入队，按内容无关的结构边界合并：25s 静默窗口、4 回合批量或 60s 最大延迟。已被 `memory_remember`/`memory_forget` 成功处理的回合不会重复提取；没有工具调用且未被显式保存的孤立单回合（如问候）会延迟到下一回合合并或显式 `/flush`/重启恢复，不按定时器发起空闲模型请求。不按关键词、长度或语言永久丢弃候选。提取直接物化到 `06-Memory/`，不再镜像第二份观察。
- **Dream 增量整理**：只处理游标之后新增的自动学习笔记，支持合并、取代、归档与空操作；用户手写/明确记住的笔记不被自动覆盖；没有新内容不调用模型。复用既有调度器，跨 Host 用持久化 Space 租约互斥；所有 Capture/Dream 调用进入统一 Usage Ledger。

## 生命周期、纠正与遗忘

状态：`draft`（候选）、`active`、`superseded`、`expired`、`archived`、`rejected`、`deleted`（遗忘）；`valid_from`/`valid_until` 控制时间有效性。矛盾的新旧事实不会同时作为当前事实召回。

遗忘（`memory_forget`、`leveler memory forget --hash`、UI 遗忘）绑定预览内容的 BLAKE3，写入 tombstone 与内容/文本/路径指纹，移除 Vault 笔记并清理搜索/召回缓存；待执行的 Capture/Dream 也不会恢复被遗忘内容。用户之后显式重新提供同一事实可恢复；自动路径保持抑制。遗忘长期记忆不删除独立知识笔记、用户手写 Vault 文档、原始会话或外部备份；当前会话仍可能保留此前对话内容，这是会话历史边界。CLI `leveler memory forget --auto-learned` 只清除自动学习笔记，保留用户手写笔记。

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
leveler memory archive <path> / restore <path>
leveler memory forget <path> --hash <BLAKE3> [--fact "<line>"]
leveler memory forget --auto-learned
leveler memory reindex [--json]
leveler memory dream [--json]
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
