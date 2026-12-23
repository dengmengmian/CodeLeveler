# UX-R1 真实界面审计（修改前）

## 审计方式

- 在真实 Electron 原生 MindSpace 窗口（merge R5 Final main 后工作区）中，以隔离 HOME/Vault/profile 打开 Chat + MindSpace；使用既有 96-check 验收与逐张真实截图检查浅/深主题及 1600/1280/960 布局。
- 修改前截图归档在 `evidence/ux-before/`（同数据、同 fixture、同脚本状态）；对应运行 `acceptance-before.json` 为基线 96 checks PASS。
- 逐页检查工作区首页、文件目录、Markdown 阅读/编辑、多标签、PDF、图片、OCR 对照、DOCX/TXT、全局/局部图谱、AI 审核、Attention、来源详情、Revision 历史、设置维护、Backup/Restore、Token/Cost、Cutover/Rollback、空/加载/错误/冲突状态。
- 不以自动化检查通过替代视觉检查；每项问题记录页面/组件/位置/目标/类型/是否已有入口/建议/键盘无障碍影响。

## 问题清单

| ID | 页面/组件 | 当前问题（修改前） | 用户目标 | 类型 | 其他入口 | 建议归属 | 键盘/无障碍影响 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A01 | Explorer | 顶部重复 `知识首页` 行、底部 `组织 → 待确认建议` 行与 Rail 重复；`MINDSPACE / SPACE` eyebrow 与 Chrome 重复 | 找到文件/资料 | DUPLICATE_ACTION / VISUAL_NOISE | Rail 工作区/审核 | Rails 负责一级模式；Explorer 只留目录/搜索/最近 | 移除后仍由 Rail 可聚焦按钮可达 |
| A02 | Chrome/Explorer foot | `真实 Runtime`、`MINDSPACE UI V1`、`MKP V1` 等实现/版本字样默认常驻 | 专注知识 | REDUNDANT_LABEL / EXCESSIVE_EXPLANATION | 状态由断线 banner 表达 | 保留连接点与简短状态，删除版本徽标 | 不影响键盘 |
| A03 | 笔记工具栏 | 阅读模式同时出现 `编辑` 与 `对照来源`（来源同时在 Inspector 来源 tab 与正文链接中） | 编辑或看来源 | DUPLICATE_ACTION | Inspector 来源 tab | 顶部仅保留编辑；来源归 Inspector | 来源按钮保持原生 button，可 Tab/Enter |
| A04 | 笔记正文头 | 标题上方 `parent path · Markdown` 与下方 `更新/路径` 重复展示路径；`active` 与 `只读预览` 双状态 chip | 快速定位当前笔记 | REDUNDANT_LABEL | 面包屑/Explorer | 标题下保留状态、路径、更新时间一行 | 只删文本，不影响按钮 |
| A05 | 笔记正文 | 空笔记内再次出现 `开始编辑` 按钮，与工具栏 `编辑` 重复 | 开始写 | DUPLICATE_ACTION | 顶部编辑 | 空态仅提示使用工具栏编辑 | 不新增交互 |
| A06 | 笔记/Inspector | Inspector 关联页有重复描述（每行 `Wikilink 导航（来自图谱索引）`、底部“有界索引”声明）、重复“全局图谱”入口；空关系说明长句 | 查看关系/来源/历史 | EXCESSIVE_EXPLANATION / DUPLICATE_ACTION | Rail 图谱、Inspector“在图谱中定位” | 关联只保留语义/反向/Wikilink 简洁列表 + 定位；全局图谱归 Rail | 保留“在图谱中定位”按钮键盘可达 |
| A07 | 笔记编辑 | 格式栏提示“Markdown 源码 · ⌘S 保存 · MKP frontmatter… · 保存走受控 CAS”长句 | 知道保存快捷键 | EXCESSIVE_EXPLANATION | 工具栏保存/未保存提示 | 缩短为 `Markdown · ⌘S 保存` | 无 |
| A08 | 首页 | Hero 长说明段落；五个快捷按钮与 Explorer/Rail 重复；`后端与位置` 卡片展示 Vault/State 路径与 Watcher 技术说明；`最近使用` 与 Explorer 重复 | 快速回到最近知识 | EXCESSIVE_EXPLANATION / DUPLICATE_ACTION / VISUAL_NOISE | Explorer、Rail、维护页 | 首页保留最近列表 + 紧凑统计；路径/技术状态移维护页；删除重复快捷卡 | 统计改为非交互紧凑行，减少 Tab 噪音 |
| A09 | Inspector（首页/审核/维护） | 无当前文档时仍常驻 290px 并显示“打开笔记后显示…”或 R5.1 说明段落 | 中间内容优先 | VISUAL_NOISE / EXCESSIVE_EXPLANATION | 工具栏 Inspector 按钮（文档上下文） | 无文档上下文自动收起 Inspector，减少说明 | 文档页面保留 toggle 与 Esc |
| A10 | 资料阅读器头部 | `SOURCE / PDF` eyebrow、5 个技术 badge（hash/存储/解析）、常驻 `重新解析`/`遗忘资料` 低频按钮；每次打开底部固定“生成知识提案”卡 + 长说明 | 阅读资料并偶尔操作 | DENSE_TOOLBAR / EXCESSIVE_EXPLANATION / HIDDEN_PRIMARY_ACTION | 无 | 标题 + 简洁元信息 + `更多`菜单(重新解析/授权提取/遗忘)；提案生成进 Inspector 关联上下文 | `summary` + menu button 支持键盘；低频动作仍可达 |
| A11 | PDF/图片 | 对照面板默认常开占内容区约 45%，PDF 画布被挤压；全局工具栏 `对照视图：开` 与阅读器区域分离 | 阅读原件 | VISUAL_NOISE / WEAK_INFORMATION_HIERARCHY | 对照 panel | 默认关闭、画布单列优先；阅读器工具栏增加唯一 `对照` toggle；点击来源定位时自动打开 | 原生 button `aria-pressed` |
| A12 | PDF/图片对照面板 | 面板顶部 `SOURCE / OCR` + 长解释段落；结果行出现 `校验 … · run 1 · attempt 1 · … · null`（空值被渲染） | 核对原件与模型结果 | REDUNDANT_LABEL / EXCESSIVE_EXPLANATION / VISUAL_NOISE | Inspector 关联/历史 | 删除重复 eyebrow/长段；保留必要 `model_derived` 与发送前确认说明；移除 null/内部运行参数 | 去掉无意义文本 |
| A13 | DOCX/TXT | 阅读器内部重复 H1 文件名与 eyebrow；`提取内容视图`解释长句；底部相关知识节点与 Inspector 重复 | 阅读提取内容 | DUPLICATE_ACTION / REDUNDANT_LABEL | Inspector 关联 | 统一资料头部标题；保留 `提取内容视图` 标签；相关节点只在 Inspector | 不影响键盘 |
| A14 | 图谱工具栏/画布 | 面包屑和内容区重复 `知识图谱` 标题；`有界视图`、`真实 Node/Relation/Wikilink` 长说明；底部常驻操作提示遮挡/占空间；Inspector 默认 3 段关系约定说明 | 看图/找节点 | REDUNDANT_LABEL / EXCESSIVE_EXPLANATION / VISUAL_NOISE | Rail 图谱入口 | 删除重复标题与长句；统计简化为节点/边；操作帮助收纳为底部 `?` 可展开，缩放独立 footer | `details/summary` 可键盘展开；画布节点 tabindex/Enter 保留 |
| A15 | 图谱 Inspector | 选中节点同时显示“真实关系（方向）”与“视图中的关系边”重复列表；每段后追加语义/Wikilink 约定长句 | 查看节点关系与来源 | DUPLICATE_ACTION / EXCESSIVE_EXPLANATION | 图边 | 删除重复关系边列表与约定长句；默认空态仅“选择节点或关系查看详情” | 保留原始点击目标 |
| A16 | 审核列表/详情 | 标题/列表显示原英文 `create_node · requires_approval`、完整 proposal/issue id/hash；8 格技术信息默认展开；7 个过滤 chip；列表空 conflict 时渲染 `null`；详情右上 `刷新`；动作后筛选仍停留旧状态导致“左列新提案、右列旧已应用”错配；长段“Capture 落盘…”“low_auto…”说明 | 快速完成审核判断 | DENSE_TOOLBAR / EXCESSIVE_EXPLANATION / WEAK_INFORMATION_HIERARCHY / VISUAL_NOISE | List row / 事件自动刷新 | 中文操作类型/风险；目标文件名标题；筛选改原生 select；技术信息折叠 `<details>`；证据/历史简洁；动作成功切换至全部筛选保持详情与列表一致；`null` 修复 | 原生 select/summary/dialog 键盘可达；动作按钮保持唯一主入口 |
| A17 | Attention/Review 详情 | 原始 observation/source id、事件 JSON、长说明占位；动作标签“标记已解决/重新评估”与任务文案不统一 | 处置 Attention | EXCESSIVE_EXPLANATION / REDUNDANT_LABEL | 列表 | 标题本地化为“事项类型 · 目标笔记”；技术信息折叠；动作“关闭/暂缓/忽略/重新打开/重新评估”；历史保留时间/动作/原因 | 保留所有动作按钮为原生 button |
| A18 | 资料 Inspector/来源/历史 | 资料历史默认长句“内容寻址…解析器…”，来源 tab 底部说明；OCR 结果行技术 provider/model；关联点击只切 tab 不打开面板 | 查看来源/历史/OCR | EXCESSIVE_EXPLANATION / INCONSISTENT_INTERACTION | 阅读器对照 toggle | 关联 OCR 点击直接打开对照并定位页；历史用紧凑 kv；删除重复说明；提案生成移入此上下文 | 点击仍为 button；kv 文本可读 |
| A19 | 设置维护 | 标题 eyebrow + 长段投影说明 + 顶部 `刷新` 与内嵌卡刷新重复；Inspector 长段；嵌入卡片被压缩成两列，`knowledge-kv-label` flex-basis 132px 在纵排后形成巨大竖向空白、长路径断词 | 检查备份/切换/健康 | EXCESSIVE_EXPLANATION / WEAK_INFORMATION_HIERARCHY / VISUAL_NOISE | Maintenance tabs/内部按钮 | 删除 eyebrow/长段/重复刷新/Inspector 说明；嵌入卡单列、kv 纵向紧凑、宽度充分利用 | 原生 tabs/按钮保持键盘可达 |
| A20 | 非活跃后端/空态 | Uninitialized 被标题写成“知识空间已禁用”并直接暴露英文 runtime 路径/CLI 提示；空 Vault 在存在 canonical 目录时不显示空态；Explorer 空态重复按钮与 header 重复 | 明确原因与下一步 | WRONG/EMPTY_STATE_PROBLEM / EXCESSIVE_EXPLANATION | 维护/备份切换 | 统一 `mindSpaceInactiveView` 文案：未初始化/禁用/Legacy 区分且不暴露内部路径；空态仅简洁文案 + 主按钮；空目录条件修复 | 空态按钮仍可键盘操作 |

## 结论

修改前最严重的是：**同一动作跨区域重复（来源、首页快捷、Inspector/正文/工具栏）、默认展示大量技术/架构解释、阅读器与图谱被常驻对照/帮助/说明挤压、审核详情技术字段过载且存在 null/筛选错配**。修改后原则：同一工作场景每项主要动作一个主入口；低频动作收进 `更多` 或 Inspector；技术事实可展开/在维护页查看；风险与状态信息绝不删除。

修改前后证据见 [visual-before-after.md](visual-before-after.md)、`evidence/ux-before/` 与 `evidence/ux-after/`。
