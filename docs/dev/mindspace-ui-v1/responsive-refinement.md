# 响应式与密度细化（UX-R4）

## 布局与断点

| 断点/尺寸 | Rail | Explorer | Inspector | 内容行为 |
| --- | --- | --- | --- | --- |
| >1320（1600×1000 视觉） | 62px | 254px | 290px（仅笔记/资料/图谱上下文） | 三栏文档工作区；首页/审核/维护自动收起 Inspector，内容占满 |
| ≤1320（1280×800） | 62px | 228px | 256px（上下文） | 文档 padding 36px；首页/审核/维护无 Inspector 释放 ~256px；PDF 默认单列画布 |
| ≤1100（960×600） | 62px | 228px（可收起） | 覆盖层（`ms-inspector-open` + toggle） | 正文 padding 40px（≤840 变 22px、Rail 52px）；无水平页面溢出；维护卡与首页布局单列 |
| 窄屏 ≤840 | 52px | 覆盖层可收起 | 覆盖层 | Explorer/Rail 紧凑；图谱帮助 popover 宽度收窄；main 内容优先 |

## 修改点（修改前问题 → 修改后）

- **首页/审核/维护**：修改前 Inspector 常驻 290px（在 1280 占 20%+）并显示重复说明；修改后无文档上下文自动收起，恢复为完整内容宽度；工具栏 Inspector 按钮只在有上下文时出现。
- **PDF/图片**：修改前默认左右对照分割（`1.1fr .9fr`，主画布约 55%），再叠加 Inspector；修改后默认单列 `ms-asset-single`（主画布 100%），对照通过画布工具栏 `对照` 按需展开；来源定位（page/chunk）自动打开对照并定位。
- **资料头部**：修改前 eyebrow + 5 badge + 3 常驻按钮在 960 拥挤；修改后标题一行 + 元信息一行 + 唯一 `更多` 菜单。
- **图谱**：修改前标题/统计/常驻帮助造成工具栏两行及画布底部占用；修改后移除重复标题、压缩统计、帮助收纳到 footer `?`，缩放/帮助在独立 footer，不遮挡节点。
- **审核**：修改前 7 个筛选 chip + 模式 tabs + 列表造成左侧密；修改后模式 segmented + 原生 `<select>`，详情技术网格折叠，1280/1600 更宽。
- **维护**：修改前嵌入两列网格 + kv label 132px 在纵排产生大空白、路径逐字换行；修改后单列卡、kv 纵向紧凑、无 Inspector，1280/1600 可读。
- **工具栏**：笔记阅读仅 `编辑` 文本动作；编辑模式 `保存修改`/`完成`；资料全局工具栏无 OCR toggle；审核详情无刷新按钮；维护头部无刷新按钮。

## 验证结果

- 真实 Electron 最终视觉矩阵：`1600×1000`、`1280×800`、`960×600` × light/dark 共 6 张（`v1-workspace-{light,dark}-{1600,1280,960}.png`，输出 3200×2000 / 2560×1600 / 1920×1200），外加图谱 light/dark、PDF 默认/对照、Editor、OCR/consent、审核、维护、home、local graph 与 closure 17 张边缘截图；全部为真实窗口。Before 基线原脚本旧高度 900/640 与最终契约的差异在 `visual-before-after.md` 明示。
- `responsive_960_compact` 真实断言：`documentElement.scrollWidth <= innerWidth`（无横向页面滚动）、Explorer ≥ 200px、内容区 ≥ 400px；960px 下 Inspector 为覆盖层且默认收起。
- 1200/1280 首页/审核/维护 Inspector 不占位；note/asset 打开时 Inspector 0.2s 过渡后 ≥ 240px（acceptance 等待过渡后断言）。
- 长内容：笔记正文 `max-width: 790px` 舒适阅读宽度；PDF/图片/图谱保留大画布；维护长路径在单列 kv 中换行不溢出；弹窗/菜单 `max-width` 限制。
- 失败记录：在优化前 `v1-pdf-reader-light-1280` 截图中旧脚本未等待渲染完成出现 loading overlay；已在新 acceptance 中在 canvas 渲染完成后分别截取默认聚焦图与对照图，避免把 loading 当作视觉对照。
