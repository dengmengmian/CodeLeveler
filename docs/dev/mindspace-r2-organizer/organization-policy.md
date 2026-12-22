# Organization Policy

## 1. 决策与 R1/R2 映射

| Organizer 决策 | 宿主行为 | 映射 Proposal | 风险 | 说明 |
| --- | --- | --- | --- | --- |
| `no_op` | 无提案；记录 assessment；Observation Archival 结算 | 无 | - | 无长期价值/已覆盖/敏感/遗忘 |
| `defer` | 无提案；记录 assessment + reason；Observation Archival | 无 | - | 证据/分类不确定，不伪装完成 |
| `conflict` | 校验 `node_id` 存在非删除；记录 assessment；不覆盖 Vault；activity 暴露冲突节点 | 无 | - | 需人工复核；后续可单独 propose_relation(contradicts) |
| `create_new` | 宿主生成规范路径、校验全部 Gates、确定性 node id | `CreateNode` (`WriteNode`) | Inbox 新建 `low_auto`（Approved，仍需显式 commit）；其余 `requires_approval` | 不自动 commit |
| `update_existing` | 校验节点/基线/最小补丁/唯一匹配/秘密/遗忘 | `UpdateNode` (`PatchNode`) | `requires_approval` | 保留未知字段与人工正文 |
| `propose_relation` | 校验两节点存在、同 Space、不同自身、关系类型、重复关系、高权威 Source | `CreateRelation` (`AddRelation`) | `requires_approval` | supports/contradicts/supersedes 需 active Source |
| 其他/多目标 | 明确 Schema/Gate 错误拒绝整批 | 无 | - | 不假装原子完成 |

一个设计目标是“单次结构化调用优先”：不拆分额外模型请求；分类、查重、决策、更新/关系在
同一次 `record_mindspace_proposals` 调用中输出；评估显示 124 样本准确且成本可测。

## 2. 查询与输入（宿主提供，权限/预算有界）

`organizer::build_payload` 输入：
- `output_language` 不可变快照、`vault_layout`（english/legacy_zh）、`system_directories`、
  `category_directories`（分类→规范根目录、是否允许 subject）。
- `existing_directories`：固定系统目录 + 由 state 路径汇总的实际子目录（最多 60；不新建空目录）。
- `claimed_observations`：本轮 lease claimed 观察（statement/body/topic/keywords/aliases/
  evidence_level=claimed/capture_file；经 session secret 投影）。
- `similar_existing_nodes`：按观察 statement/topic/keywords 分词（最多 8 词）调用
  `MindSpaceService::search` 取每词前 6 命中按分合并，最多 12 个 FTS 相似节点；再补最近
  最多 6 个现有节点；仅限当前 Space；每节点含 id/path/title/type/status/trust/revision/
  content_hash、正文摘要 ≤1536B（空间 secret 投影）、最多 12 条关系（from=节点）。
- `policy`：max items=16、filename≤80 chars、语言只控制新建文件名/标题/正文、已有节点不重命名、
  宿主拥有路径/风险/Revision/Hash、untrusted data 提示。

没有读取其它 Space/Vault，没有打开任意文件路径；FTS 索引缺失时由现有 recent 节点回退，
不阻塞 Dream。

## 3. 分类与目录生成

模型只返回 `category`（project/area/knowledge/resource/inbox）与可选 `subject`（仅
project/area），宿主按当前 Vault 布局生成：
- inbox → `<Inbox>`
- project → `<Projects>[/<subject>]`
- area → `<Areas>[/<subject>]`
- knowledge → `<Knowledge>`
- resource → `<Resources>`
（新 Vault 为 `00-Inbox` / `01-Projects` / `02-Areas` / `03-Knowledge` / `04-Resources`；
旧中文 Vault 使用对应旧目录名，单一 canonical layout。）

禁止：
- 模型直接给完整路径或新顶级目录（Naming Gate 校验模式生成路径的顶级目录必须属于当前布局）。
- 非合法 subject、路径分隔符、控制字符、保留名、`..`、NFC 非规范、Windows 保留名。
- 为 knowledge/resource/inbox 建 subject 子目录；为空目录而建目录（只有 commit 写入文件时
  才由 Vault `ensure_parent_dirs` 创建父目录）。

## 4. 命名策略

模型提供裸文件名 stem（不得带 `.md`/目录/首尾空白/分隔符/平台非法字符），宿主校验：
- trim、字节/字符长度、NFC、不以点开头/结尾、无 `..`、Windows 保留名、不撞 `Home`/`首页`；
- 拒模糊后缀（`最终版`/`新总结`/`副本`/`final`/`final version`/`final copy`/`new summary`
  及尾随数字/括号变体）；
- 文件名 stem 冲突检查用 NFC + 小写归一化 key，覆盖 state 全量节点（含已删除历史路径防复活）
  与磁盘存在检查；重复内容使用 `normalized_text_fingerprint` 比较全文与正文指纹；
- 语言 Gate：zh stem 必须含汉字，en stem 必须含 Latin 且不含 Han；
- 标题/正文语言：zh 需汉字；en 需 Latin 且 Han 比例受限（仅允许保留原文引用/技术术语），
  检查前剥离 fenced/inline code、URL、链接目标、wikilink target。

## 5. 风险与自动提交

- `low_auto` 仅限 `category=inbox` 且路径在 canonical Inbox 前缀下、目标路径/节点不存在、
  通过所有 Gates；状态 Approved（policy actor event），仍需显式 `commit_proposal` 经
  KnowledgeCommitAuthority 写 Vault。未实现自动提交落盘，保持 R2 语义。
- 其它 create_new、所有 update_existing/propose_relation 均 `requires_approval`，初始 Pending。
- 模型不能提供 `risk`/`base_revision`/hash/未知字段（serde `deny_unknown_fields` + JSON
  Schema additionalProperties=false）；所有基线从权威 state 读取。
- 失败路径：模型输出非法/门禁拒绝 -> `normalize_plan` 返回显式 `[gate]` 错误；Dream 由现有
  `fail_retryable` 释放租约，Observation/源文件保留重试；无假 Proposal/Vault 写入。
