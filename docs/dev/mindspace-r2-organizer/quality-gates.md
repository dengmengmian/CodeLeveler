# Quality Gates

所有 Gates 由宿主确定性代码 `products/codeleveler/leveler-app/src/mindspace/{quality,organizer}.rs`
执行，返回带 `[<gate>_gate]` 前缀显式错误；模型只能提供决策/文本/证据引用，不能自报通过、
提供 risk/hash/base/路径（新增路径由宿主生成）。

| Gate | 实现检查 | 主要错误与测试 |
| --- | --- | --- |
| **Schema Gate** | 决策枚举与每决策允许字段（拒绝跨决策多余字段）；`deny_unknown_fields`；数量≤16、title/content/node_type/filename/relation 等类型/长度/控制字符；生成 Markdown 可被 `parse_document`+`parse_mkp` 解析（`render_new_node`） | `[schema_gate]`；`schema_asset_is_valid_and_rejects_risk_and_unknown_fields`、`mismatched_decision_fields_are_rejected_by_schema_gate`、真实 S089 日志 |
| **Evidence Gate** | 每项 evidence 非空≤32；必须是本轮 claimed 批次中的 observation_id 或精确 capture_file；persisted Observation 存在且非 Forgotten/Rejected；收集 active Source；高权威关系（supports/contradicts/supersedes）必须至少有 active Source | `[evidence_gate]`；`normalize_plan_rejects...`（原 R2 迁移为 Organizer 测试）、确定性语料 128 次证据拒绝 |
| **Identity Gate** | Node/Relation/Operation 确定性 ID；update/relation/conflict 目标节点存在同 Space；relation from≠to；create node id 不重复；relation id 确定性；Space ID 绑定 | `[identity_gate]`；`relation_requires_real_nodes_distinct_and_not_duplicate`、`unknown_update` 测试、确定性语料 identity_gate 8 次 |
| **Dedup Gate** | 路径 NFC+小写碰撞、state/磁盘已存在路径；全文/正文 normalized fingerprint 与全部现有节点比较；重复内容/路径拒绝；旧 R2 拒绝抑制.test | `[dedup_gate]`；`create_then_update_dedup_and_no_op_stability`、确定性语料 duplicate_existing 8 次 |
| **Naming Gate** | stem 非空/trim/NFC/长度/非法字符/首尾点/`..`/Windows 保留名/Home 冲突/模糊后缀；subject 同类校验且仅 project/area；宿主拼接规范系统目录路径，验证 `validate_markdown_path` 与顶级目录属于当前布局；不建空目录 | `[naming_gate]`；`quality::tests::naming_gate_rejects_illegal_reserved_vague_and_nf_conflicts`、`subject_gate...` |
| **Language Gate** | 新建节点 filename/title/body 按不可变语言快照：zh 需 Han，en 需 Latin 且 stem 不含 Han、正文 Han 比例受限；剥离 fenced/inline code/URL/链接目标/wikilink target 后判断；update 不做严格语言拒绝（允许保留原文混合） | `[language_gate]`；`quality::tests::language_gate...`、`mindspace_language` 集成、确定性语料 78 次反向语言拒绝、真实 S013/S071/S074 |
| **Governance Gate** | 模型不得提供 risk/base/hash/未知字段；宿主重算 risk（仅 canonical Inbox create_new 且无目标冲突为 low_auto，其它 requires_approval）；base revision/hash 从 state；operation/relation id 确定性；secret 检测 `ensure_no_secret` + `sanitize_model_visible` 有变更即拒绝（不存 `[REDACTED]` 知识卡）；文件写仍只经 Proposal/Commit Authority | `[governance_gate]`；`secret` 检测测试；确定性语料 sensitive 4 次拒绝；集成 `captured_secret_shapes...`、`file_tools_cannot_directly_write...` |
| **Evolution Gate** | update 目标状态非 Deleted/Superseded、基线 hash 一致、old_text 唯一、拒绝整篇替换；relation 重复/状态/来源校验；suppression 检查 title/content/new_text；conflict 目标非删除且 reason 非空；不支持多目标组合（Schema 决策字段隔离） | `[evolution_gate]`；`create_then_update`（conflict/no_op）、确定性语料 evolution_gate 22 次、rewrite 拒绝、重复关系拒绝 |

## 组合执行顺序

`Schema/Evidence` 解析 -> 决策字段检查 -> `Identity/Naming/Language/Governance/Evolution/Dedup`
（create_new 宿主生成路径后执行 Dedup）；失败即整批显式 error，不产生部分 Proposal。
通过后 `create_proposal`（R1）仍执行 suppression/secret/operation 幂等；`commit_proposal`
仍执行 CAS/hash/revision/intent 恢复/KnowledgeCommitAuthority。

## 不做的事

- 不要求知识最小字数、不按行业/表达风格黑名单删内容（参考 BrainOS 但不固定模板）。
- 不把模型自述 “gate passed/failed” 当证据；不将 Gate 失败包装成成功或自动 fallback。
- 未实现跨语言语义向量查重（R4 范围），lexical normalized 去重与模型相似节点输入联合使用。
