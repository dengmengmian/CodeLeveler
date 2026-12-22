# R4 Readiness

状态：`R4_READINESS = PASS（READY_NOT_STARTED）`；`R4 = NOT_STARTED`；本专项未实现 R4 功能（未做 R4 需求规格范围外能力）。R3 为后续 R4 提供的就绪基础如下；这些不宣称 R4 已完成。

## 已就绪能力

- 完整 typed MindSpace protocol（命令/事件/查询/动作/结果/相关 ID/CAS 哈希/上界）与 schema 黄金守护，可扩展 R4 能力而不破坏客户端边界。
- 单一 `KnowledgeCommitAuthority`；用户编辑、自动提交、提案审批/提交/冲突/重评与崩溃恢复均复用，不存在第二写入管线。
- 持久 Attention/KnowledgeIssue 模型、证据引用、审计与受控重评（含确定性 operation id 恢复）。
- 稳定 Node/Relation/Wikilink 投影与真实 Obsidian 互操作、重建索引能力。
- Desktop 知识空间、TUI `/memory`、CLI 共用同一协议与权威，无产品私有状态机复制。
- R0–R2+ 继承回归、Legacy Memory、Coding Agent、架构门禁、真实 Provider/Desktop/Obsidian/TUI 验收基线。

## R4 需要另行设计/实现的内容（不在本轮）

- 多模态知识/图片与更丰富交互（需遵守多模态输入规则）。
- 云端/多设备同步、共享协作、租户/权限模型扩展（需安全与架构评审）。
- 自主知识演化/主动行动的更高级自治能力、长期评测与成本控制。
- Windows/Linux 真机验收补齐、更多 Provider 与 Obsidian 插件/同步场景实机验收。

## R4 前建议关注

1. 将本轮未做的 Desktop 30s 动作超时延迟注入、Windows/Linux 真机、长期 soak 纳入 R4/发布门禁。
2. 保持 FullAccess Shell 边界说明透明：若未来要求 Vault Shell 写隔离，需要单独安全设计与任务授权，不纳入 R3。
3. 扩充真实模型输出波动下的评测集（不同模型/语言）并记录可重复基线。
