# 说明文字精简（UX-R3）

## 原则

删除重复标题、实现细节、开发/架构说明与无行动作用的空话；**保留**用户作决定必需的风险、状态、来源和权限信息。

## 精简映射

| 位置 | 修改前 | 修改后 | 处理理由 |
| --- | --- | --- | --- |
| Chrome | `真实 Runtime` + `MINDSPACE UI V1` chip | `Runtime 已连接/未连接` + 连接点 | 版本/实现不是日常决策信息 |
| Explorer header/footer | `MINDSPACE / SPACE` + `MKP V1` | 仅 Space 名 + `本地知识空间/Legacy/已禁用/未连接` | 重复 Chrome/技术版本 |
| 首页 | Hero 段落“你的笔记、原始资料…受控知识链路…左面板按需展开” | 删除 | 标题与界面已表达 |
| 首页 | 后端/Vault/State 路径/Watcher 细节卡 | 删除；Watcher 错误保留 warning banner；技术路径在维护健康页 | 技术信息按需查看；异常仍可见 |
| 首页空态 | “Vault 为空。创建第一篇 Markdown 笔记，或从 04-Resources 导入一份真实资料。” | `暂无笔记` + `新建笔记` | 简短空态，行动明确 |
| 首页加载 | “等待运行时回答 Status 查询。” | 仅 `正在读取知识空间…` | 不暴露协议名 |
| Explorer 空态 | 同样的长引导 + 重复新建/导入按钮 | `暂无笔记`（头部新建/导入已可见） | 消除重复按钮 |
| 未初始化/禁用 | 直接显示英文 `MindSpace state is not initialized at /Users/...; run leveler mindspace init first` / `legacy memory rollout is off...`，或错称“已禁用” | `MindSpace 尚未初始化` + 简洁中文下一步；`知识空间已禁用` + 明确关闭说明；Legacy 清晰标注 | 保留准确原因与下一步、去内部路径/CLI 提示 |
| 笔记头 | 上方 `parent · Markdown` 路径行重复下方 path；`active` + `只读预览` | 状态 pill + 路径 + 更新时间一行；删除重复路径行/状态 chip | 消除重复标题/元信息 |
| 笔记编辑 | “Markdown 源码 · ⌘S 保存 · 顶部 MKP frontmatter 由 Runtime 维护，请保留 · 保存走受控 CAS 写入” | `Markdown · ⌘S 保存`（保存按钮 tooltip 保留 CAS 语义） | 减噪；CAS 在保存/冲突状态仍清晰 |
| 笔记空态 | “这篇笔记还没有内容。” + 开始编辑按钮 | `暂无内容。点击工具栏「编辑」开始写作。` | 不重复按钮 |
| 外部修改警告 | 长句“磁盘上已被其他编辑器修改…保存时由 Runtime 做 CAS 校验…” | `笔记已在外部修改；当前草稿保留，保存时会做 CAS 校验，不会直接覆盖。` | 保留关键保护信息 |
| 冲突 banner | `基线哈希…当前哈希…当前修订…` | 保留两栏完整草稿/服务器对比与恢复选项；哈希信息保留（不删除判定依据） | 高风险冲突信息不弱化 |
| 资料头部 | `SOURCE / PDF` eyebrow、`parsed · 原件可用 · application/pdf · 托管原件 · hash` | `PDF · 16.8 KB · 2 段`；仅异常/外部状态显示 badge（提取内容视图/原件不可用/外部引用） | 技术细节移 Inspector 历史 |
| 对照面板 | “左侧是真实原件渲染；此处提取文本来自原件文本层/解析器。OCR 与视觉理解结果标记为 model_derived，二者不混同。” | 删除段首长说明；动作旁保留 `发送页面/图片前会确认；结果由模型生成（model_derived），不替代原文/原件。` | 保留隐私/派生性质，删除空话 |
| OCR 结果行 | `校验 … · run 1 · attempt 1 · time · null` | 时间 + `model_derived` + 可见文字/描述/元素/未知/用量；移除 null 与内部校验参数，错误/远端未知保留 warning | 去冲突/噪音，保留透明性 |
| DOCX/TXT | 内层重复 H1/eyebrow + “提取内容视图：按 R4 提取顺序…”长句 | 头部保留 `提取内容视图` chip；正文直接显示提取内容；错误/截断 warning 保留 | 标题不重复，视图类型仍明确 |
| 资料 footer | “模型只能通过 Organizer…Commit Authority…” | 删除卡片；Inspector 提案按钮 tooltip 说明“只发送有界提取片段，结果进入待审批提案” | 保留风险提示、去架构说明 |
| 图谱工具栏 | “当前 Space 的全局关系（有界视图）”“真实 Node / Relation / Wikilink” | `8 个节点 · 4 条边`；截断时 `显示 x / 共 y … 大图已简化` | 状态简洁；大图降级仍明示 |
| 图谱帮助 | 常驻 footer 操作长句 + Inspector 关系约定两段 | footer `?` 展开帮助；Inspector 默认 `选择节点或关系查看详情` | 按需帮助，不长期占画布 |
| Graph Inspector | 每项后“语义关系来自宿主…不会由 Wikilink…” | 删除重复解释；保留方向/类型/来源/dangling warning | 规则已由类型/边样式表达 |
| 审核标题 | `create_node · prop_...` / risk 英文 | `新建笔记 · 资料部署结论` / `需审批` / 状态中文 | 面向用户，隐藏 ID 到技术信息 |
| 审核信息网格 | 默认 8 格（target ids/model/op id/hash…） | `<details>技术信息</details>` 默认折叠 | 仍可按需审查 |
| 审核说明 | “该 low_auto 提案已被策略确定性批准…”、“以上是 Capture 落盘…”、“用该提案原始证据…” | `已由策略批准，仍需提交应用。` / 删除末尾声明 / 重新评估 confirm 保留关键动作说明 | 保留决策影响，删架构叙述 |
| 审核动作 | `放弃建议（拒绝）` / `基于最新内容重新创建受控提案` / `标记已解决` | `拒绝` / `重新评估` / `关闭`（confirm/提示说明影响） | 动作明确；标题/说明不丢语义 |
| Inspector 关联 | `没有正式语义关系（Wikilink 不会被当作语义关系）。` / `Wikilink 导航（来自图谱索引）` / “反链来自有界索引…” | `暂无语义关系` / `双链` badge / 删除声明 | 减少重复 |
| 资料 Inspector | “资料按内容寻址保存，没有笔记式 Revision 历史…”长句 | 历史 tab 紧凑 key-value：导入/更新/解析状态/解析器/存储/哈希 | 技术事实按需保留 |
| 维护头部/Inspector | “Token 与成本、备份与恢复预检…不会主动干扰…”+ 长段说明 + 刷新 | 仅标题 + `CodeLeveler 设置`；删除说明与重复刷新；Inspector 自动收起 | 内容优先；页面内容自释 |
| 维护嵌入卡 | 2 列狭窄 + `knowledge-kv-label` 132px basis 造成巨大空白 | 单列卡、kv 纵向紧凑、路径自然换行 | 可读性与宽度利用 |
| 状态栏 | `Markdown · MKP V1 · 只读预览 · 受控保存 · 修订 rev_...` / `Node / Relation / Wikilink` | 文档类型 + 已保存/未保存/编辑中/原件状态/全局或局部 + 离线提示 | 去掉重复/技术串 |

## 明确保留的重要信息（未删减语义）

- 未保存草稿、保存失败、CAS 冲突、只读/截断限制、外部 Obsidian 修改提示。
- Source 不可访问/无原件、原件不可用/外部引用未授权、遗忘不可撤销确认。
- OCR/Vision 由模型生成 `model_derived`、发送外部 Provider 前 consent 明细（Provider/Model/页面数/上传规模/费用估算/不自动核验）。
- Delete/Restore 实际影响、Restore displaced 保留、Backup/Restore/Cutover 数据路由说明与确认框。
- Token/费用估算 vs 实际账单说明、未知费用显示未知而非 0。
- Runtime 断线、未知操作结果（超时/发送失败标记结果未知，不自动重放）。
- Ink error/empty/loading 状态的真实原因与下一步动作。
