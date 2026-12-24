# Visual Comparison

## 对照材料

- v0.3 设计原型截图：`docs/design/mindspace-ui-v1-2/screenshots/`（离线原型浏览器渲染；仅作设计参考，不作为正式产品截图）。
- 实施前真实 Electron 基线：`docs/design/mindspace-ui-v1-2/screenshots/current-electron/`（`current-frontmatter-*`、`current-edit-light-1280.png`、`current-graph-*`、`current-read-*`）。
- V1.2 正式产品真实 Electron 截图：`docs/dev/mindspace-ui-v1-2/evidence/main-validation/real-electron/v12-*.png`（11 张）与 `evidence/main-validation/graph10k/graph-10k-light-1280.png`。
- V1.2 分支同套截图：`evidence/real-electron/v12-*.png`。

## 实施前后主要变化

| 区域 | V1.1 基线 | V1.2 实现 |
| --- | --- | --- |
| Frontmatter / 标题 | 真实笔记 `附件frontmatter` 解析失败时编辑/阅读退回源码，正文上方出现原始 YAML 与重复 H1 | 默认隐藏 frontmatter 与重复 H1，显示单一内联 H1 + 折叠“属性 14”卡片；修复 serde 零缩进后 `current-frontmatter-source` 类回退不再出现于正常笔记 |
| 工具栏 | 模式/保存/搜索等多组按钮分散 | 阅读/编辑/源码三段切换 + 保存状态胶囊；重复保存/搜索按钮移除；新建入口集中在文件树 |
| Properties | 旧面板常驻/只读展示 | 默认折叠一行摘要，展开后自定义字段输入/源码入口、托管字段只读标签 |
| 图谱 | 静态矩形/缓存布局 | 力导向聚类、悬停邻居/淡化、缩放/平移/拖节点、设置面板；默认标签隐藏 |
| 文件树 | 普通点击/少量操作 | 右键/键盘上下文菜单；新建笔记带目录树与内联子文件夹；删除进回收站并可恢复 |

## 与 v0.3 原型的差异（如实）

| 项 | v0.3 原型 | 正式 Electron | 说明 |
| --- | --- | --- | --- |
| 视觉外壳 | 单独的 Graphite 演示壳，顶部 `原型 v0.3`、演示状态/演示数据文案 | 既有 CodeLeveler Desktop 独立 MindSpace 窗口壳：顶部运行时连接状态、真实 Rail 导航图标、真实 Space 名 | 继承 CodeLeveler 产品壳，不复制原型演示栏 |
| 主题与排版 | 暖白/暖深背景、较大的标题/留白；正文字号与间距按原型 token | 复用产品 Graphite token 与现有样式体系；阅读正文 max 800px、15px/1.78 行高 | 语义层次、属性折叠、模式分段、图谱交互一致；具体像素/留白非逐像素复刻 |
| 数据量 | 23 节点演示图谱、静态样本文档 | 真实 Runtime projection 数据（验收 9 节点；10k 投影 240 节点） | 视觉密度随真实数据；大图明确降级提示 |
| 图谱布局 | 演示数据手性/模拟力导向 | 确定性力导向仿真（种子固定、节点数少时短动画，密集/减少动效同步安定） | 聚类形态随真实关系变化，不强行匹配原型坐标 |
| 内容截图状态 | 原型固定演示状态 | 自动化验收状态（例如 v12-edit-light-1280x800 捕获了保存成功/toast 的瞬时状态） | 截图是验收过程真实产物，非精修宣传图 |
| PDF/OCR | 原型用本地排版模拟页并标明非真实 PDF | 正式 PDF.js 真实 canvas、真实 Runtime consent + `model_derived` | 生产行为胜出，不模拟 |

## 视觉验收状态

- 自动化已检查：1600×1000 / 1280×800 / 960×600 × 浅/深色共 6 组无页面横向溢出、模式按钮可见；关键状态有真实 Electron 截图。
- **未进行像素级 diff 或用户最终视觉评审**；`USER_VISUAL_SIGNOFF = PENDING`。需用户查看上述 11 张正式截图后给出最终视觉结论。
- 已知可改进点（待用户视觉评审决定是否处理）：验收截图中的 toast 与 Properties 展开状态可影响第一眼层级；Inspector 对失效关系 target 的展示较技术化；顶部路径面包屑在长标题下会截断。
