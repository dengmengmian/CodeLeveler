# 长期记忆

[English](MEMORY.md) · [文档索引](README.zh-CN.md)

CodeLeveler 可以在不同会话中使用你保存的偏好、项目约定和经验。长期记忆保存在 MindSpace 知识空间的 `06-Memory/` 目录中。默认位置是 `~/Documents/leveler-mindspace/06-Memory/`。你可以用 CodeLeveler、Obsidian 或其他 Markdown 编辑器查看和编辑笔记。

## 保存和查找记忆

在对话中输入 `/remember 回复时先给结论，再说明原因`。保存成功后，下一次请求就可以使用这条记忆。输入 `/memory` 查看和管理已有记忆。

如果希望在不同项目中使用同一条偏好，可以通过命令行明确保存到全局范围。

```sh
leveler memory remember "回复时先给结论，再说明原因" --scope global
leveler memory search "结论"
```

CodeLeveler 会在权限允许的范围内选取少量有效的用户记忆，并按当前问题检索相关笔记。当前对话召回使用词法匹配。如果没有找到某条记录，试试笔记中出现过的项目名、标识符或原词。

## 谁可以使用这条记忆？

| 范围 | 笔记目录 | 用途 |
|---|---|---|
| 全局 | `06-Memory/<Category>/` | 跨项目的个人偏好 |
| 项目 | `06-Memory/Projects/<project-key>/<Category>/` | 指定项目的约定 |
| Bot | `06-Memory/Bots/<bot-id>/<Category>/` | 指定 Bot 的记忆 |
| Bot 与项目 | `06-Memory/Bots/<bot-id>/Projects/<project-key>/<Category>/` | 指定 Bot 在特定项目中的记忆 |

目录名使用固定英文。类别包括 `Profile`、`Preferences`、`Relationships`、`Experiences`、`Decisions`、`Daily`、`Archive` 和 `General`。标题和正文可以使用你习惯的语言。

移动笔记前请核对目标目录。CodeLeveler 结合目录、身份、当前项目和访问权限判断可用范围。修改笔记属性或添加链接不能授予权限。能直接读取本地文件的程序仍受操作系统权限管辖。

## 自动学习和整理

开启自动学习后，CodeLeveler 会分批处理新增对话。已明确保存的事实会从提取任务中排除，同一轮的其他信息仍可能被学习。单独一轮没有使用工具、也没有显式保存记忆的对话，通常会等到下一轮再处理。使用 `/flush` 可以请求处理待学习的内容。

后台整理（Dream）会合并、替换或归档有变化的自动学习笔记，保留你亲自写下或明确保存的内容。提取和整理可能调用模型并产生费用。你可以用 `/dream` 发起整理，或用 `leveler memory dream --status` 查看状态。

有疑问或相互冲突的内容可能保留为草稿。整理过程中提出的知识提升建议需要审核。接受并提交后，正式知识笔记会保留来源，原记忆归档。你也可以用 `leveler memory promote` 主动创建知识笔记。

## 纠正、归档还是遗忘？

| 想做什么 | 选择 | 结果 |
|---|---|---|
| 更新一个已变化的事实 | 纠正 | 保留同一笔记里的其他事实。被替代的旧值作为历史保留 |
| 暂时停用一条记忆 | 归档 | 笔记仍在，可以恢复 |
| 移除一条事实或整篇记忆并阻止自动重新学习 | 遗忘 | 移除指定内容，并保存用于识别它的抑制记录 |

在命令行中，先用 `leveler memory show <path>` 查看笔记。纯文本模式会在标准错误中显示 `blake3` 摘要。遗忘时用 `--hash` 提供该值。如果笔记已经改变，请重新查看并确认内容。只遗忘其中一条事实时，额外指定 `--fact`。

**遗忘不会清除原始会话、独立知识笔记或外部备份。** 同一会话的历史消息中仍可能出现旧内容。直接在外部编辑器中删除文件不能替代“遗忘”操作。如果你希望重新记住某条事实，可以再次明确保存。

## 换设备与恢复

**换设备时请使用包含状态数据的 MindSpace 备份，并在恢复后核对权限和遗忘记录。** 仅同步 Markdown 文件可以带走笔记正文，但无法带走原有访问策略和遗忘保护。

- 笔记还在但检索索引需要重建时，使用 `leveler memory reindex`。
- 状态库丢失且没有完整备份时，可用 `leveler mindspace recover` 从已有 Markdown 重建知识空间和索引。混有多个知识空间标识的笔记不会被自动合并。
- 如果报告显示 `governance_state_restored = false`，请重新核对访问授权和自动学习笔记。此时外部同步带回的旧文件可能包含系统已无法识别的遗忘内容。

从旧版 `~/.leveler/memory` 迁移时，先运行 `leveler memory migrate --preview` 检查重复和冲突，再使用 `--apply`。原文件保持不变。`--rollback` 可撤回迁移后未被你修改的笔记。

## 命令行参考

以下为命令格式。用实际值替换尖括号中的内容，方括号表示可选参数。用 `leveler memory --help` 查看完整帮助。

```text
leveler memory status [--json]
leveler memory list [--scope ...] [--state ...] [--category ...] [--json]
leveler memory show <path> [--json]
leveler memory inspect <path|node-id> [--json]
leveler memory search "<query>" [--limit N] [--json]
leveler memory remember "<text>" [--scope ...] [--category ...] [--supersedes <path>]
leveler memory update <path> [--content ... | --file ...]
leveler memory correct <path> --fact "<old>" --new "<new>" [--json]
leveler memory promote <path...> --title "<title>" [--directory 03-Knowledge] (--content ... | --file ...) [--json]
leveler memory archive <path>
leveler memory restore <path>
leveler memory forget <path> --hash <BLAKE3> [--fact "<line>"]
leveler memory forget --auto-learned
leveler memory reindex [--json]
leveler memory dream [--pause|--resume|--cancel|--status] [--json]
leveler mindspace recover --vault ... --state ... [--name ...] [--kind ...] [--json]
leveler memory migrate --preview|--apply|--rollback [--json]
```

`leveler memory forget --auto-learned` 会批量遗忘自动学习的记忆。只想移除一条时，请指定笔记路径和摘要。

## 配置

默认启用 MindSpace。省略 `[mindspace]` 时，第一次明确保存记忆会初始化默认知识空间。以下示例展示如何配置自动学习、整理和召回。

```toml
[memory]
rollout = "active"        # off | record_only | shadow | active

[mindspace]
auto_capture = true
auto_dream = true
dream_min_pending = 20
idle_secs = 180
recall_limit = 6
recall_max_bytes = 6144
retrieval_mode = "auto"   # lexical | auto | hybrid
```

可以用 `vault_path` 和 `state_path` 指定笔记和状态的保存位置。相对路径以 CodeLeveler 主目录为基准。`space_id` 可指定已有知识空间。

将 `retrieval_mode` 设为 `"auto"`（默认）时，只要本地 MindSpace 状态目录（或 `embedding_model_dir` 指定路径）存在已校验的本地多语嵌入模型，就会自动启用离线本地混合检索（零远程 API 调用）；未安装模型时自动透明回退为纯词法检索。设为 `"lexical"` 则始终使用纯词法检索且不加载模型。

在 `[memory]` 中设置 `rollout = "off"` 或在 `[mindspace]` 中设置 `enabled = false` 均会在各客户端一致停用记忆能力，显式禁用始终优先于默认值；显式遗忘会同时清理 Vault 笔记及其派生索引。
