# 视觉对照（v0.2 原型 vs 真实 Electron）

## 方法

1. 打开 `docs/design/mindspace-ui-v1/prototype.html` 与 README，阅读布局/交互约定，检查 `workspace-light.png`、`workspace-dark.png`、`workspace-compact.png`、`graph-rail-active.png`；`pdf-reader.png` 在源目录缺失。
2. 在真实 Electron 原生 MindSpace 窗口中运行最终响应式矩阵并截图，保存到 `evidence/real-electron/` 与 `evidence/ux-after/`；最终契约尺寸为 1600×1000 / 1280×800 / 960×600（Before 基线原脚本高度为 900/800/640，差异及同尺寸配对见 `visual-before-after.md`）。
3. 逐项核查：Rail、Explorer、Tabs、Toolbar、Inspector、Reader、Graph、Review、维护、弹窗、状态提示；本记录基于人工查看真实截图（不含原型截图冒充）。

## 基线维度核对

| 维度 | v0.2 参考 | 真实实现（截图） | 结论 |
| --- | --- | --- | --- |
| Rail 位置/宽度 | 最左，MindSpace 下为图谱 | `v1-workspace-light-1280`/`v1-graph-light-1280`：62px，图标顺序 CL→知识首页→图谱→审核→… | 一致 |
| Explorer | 左侧 Space/搜索/目录树/数量/当前高亮 | `v1-workspace-light-1600/1280/960`：254/228/228px，搜索、按钮、目录计数、active 行、底部状态 | 一致（文字/密度按 Graphite 调整） |
| 中央 Toolbar/Tabs | 顶部操作与多标签，正文无重复按钮 | 工具栏 49px（返回/前进/面包屑/编辑/搜索/Inspector），Tabs 41px，笔记正文标题下无三按钮（自动化 `redundant_actions_removed`） | 一致 |
| Inspector | 右侧 290px 关联面板分栏 | 1280/1600：关联/来源/历史、AI 建议、关系与双链；960：隐藏为覆盖层，正文优先 | 一致，按 Graphite 细节实现 |
| Graph | Rail 图标高亮 + 全局/局部/筛选/详情 | `v1-graph-light/dark-1280`：全局面板 + SVG 真实节点边，help/缩放控件单独位于底部 footer 不遮挡节点；`v1-local-graph-light-1280`：焦点的局部关系/来源虚线 | 一致 |
| Reader | PDF 阅读器 | `v1-pdf-reader-light-1280`：PDF.js 真实 canvas 页面、页码/缩放/OCR 面板；`v1-image-ocr-light-1280`、`v1-ocr-consent-1280` | 一致（真实数据） |
| Review | AI 审核中心 | `v1-review-applied-light-1280`：提案/问题分类、状态筛选、Diff/证据/操作按钮 | 一致 |
| Maintenance | 不占主编辑导航 | `v1-maintenance-light-1280`：次级入口三分类，嵌入 R5.1 真实内容 | 符合架构修订与 R5.1 保留 |
| Light/Dark | Graphite 深浅主题 | 1600/1280/960 六个组合均无横向溢出；真实主题切换跨窗口同步 | 一致 |
| Home | 欢迎/最近 | `v1-workspace-home-light-1280`：真实 counts/recent/引导卡 | 适配项 |

## 有意偏差记录

1. **独立原生窗口**（架构修订）：窗口自身有原生标题栏/顶部应用标题条，不再有聊天外壳的圆角 sheet 外边距；内部三栏几何保留。
2. **Graphite 设计语言**：用户指示遵循现有设计规范与交互；原型配色/字体不完全逐像素照搬，颜色、状态和组件使用现有 Desktop CSS token。
3. **文件树层级与内容**：使用真实 Vault 索引目录（系统目录 + 自定义 `50-Custom`），不加入原型固定示例条目的假数据；`05-Navigation` 为真实目录。
4. **图标素材**：Rail 使用 CodeLeveler 现有图标集（新增 network/inbox/home/link/book 匹配语义），不复制原型图片/专有素材。
5. **缺少 `pdf-reader.png` 参考**：无法逐像素对照该图；以真实 PDF 阅读器功能与截图为验收依据，并在 README/report 明确记录。
6. **保存成功 banner 仍在**：`v1-workspace-light/dark` 与图谱截图截取时真实保存成功提示尚未关闭/超时，属于真实运行状态；不影响布局，不伪装无状态。
7. **Inspector 960 覆盖策略**：窄宽度不以缩窄正文换常驻 Inspector，改为工具栏切换覆盖层；满足正文优先与 `responsive_960_compact`。

## 自动截图来源

所有截图由真实 Electron `BrowserWindow` 截图 API（Playwright `page.screenshot`）生成，写入 `evidence/real-electron/`；UX Before/After 见 `evidence/ux-before/`、`evidence/ux-after/` 与 `evidence/final-electron/`；无原型 HTML 静态截图混入。截图列表、尺寸/主题/数据配对与 SHA-256 见 `visual-before-after.md` 与 `evidence/EVIDENCE_MANIFEST.json`。
