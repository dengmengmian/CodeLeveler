# Graphite Design Token 映射

## 原则

MindSpace 的 `.ms-*` 组件全部引用现有 `styles.css` Graphite CSS 变量，不引入独立主题色板或外部字体。明暗主题通过 `documentElement.dataset.theme` 切换，与聊天窗口共享 `codeleveler.settings.v1` 中的 `theme`。

## Token 映射

| 用途 | Token（现有 Graphite） | MindSpace 使用位置 |
| --- | --- | --- |
| 页面/阅读底 | `--bg-base` | 主内容、阅读器、SVG 背景 |
| Chrome/栏底 | `--bg-module` / `--sidebar-fill` | Rail/Explorer 弱分层、Inspector 表面 |
| 主文字 | `--text-primary` | 正文、标题、节点标签 |
| 次文字/说明 | `--text-secondary` / `--text-tertiary` / `--text-caption` | 路径、meta、状态栏 |
| 分隔/描边 | `--border-l1` / `--border-l2` / `--border-l3` / `--border-l4` | 面板边界、标签、卡片、输入框 |
| 悬停/激活 | `--hover` / `--hover-solid` / `--active` | 树行、Rail、Tab、图谱工具 |
| 强调/链接 | `--accent` / `--accent-soft` / `--accent-bg` / `--text-link` | 主按钮、选中态、Wikilink、图谱边/焦点 |
| 语义状态 | `--success` / `--warning` / `--error` | 保存成功、未知/冲突警告、失败状态、来源缺失 |
| 代码/引用块 | `--code-block` / `--inline-code` | Markdown code block、行内代码、原始差异 pre |
| 字体 | `--font-text` / `--font-code` | 正文/标题 vs 编辑器/代码/ID/路径 |
| 阴影/弹层 | `--panel-shadow` / `--backdrop` | 对话框、Inspector 覆盖层、菜单 |
| 动效 | `--ease` / `--duration-fast` / `--duration` | hover、面板过渡；`prefers-reduced-motion` 关闭 |

## 几何映射

| 项目 | v0.2 原型（参考） | 实现值 |
| --- | --- | --- |
| 最左 Rail | ~62px | 62px；≤840px 为 52px |
| Explorer | ~254px | 254px；≤1320px 228px |
| Inspector | ~290px | 290px；≤1320px 256px；≤1100px 覆盖层 |
| 顶部 Toolbar | 49px | 49px |
| Tabs 行 | 41px | 41px |
| 状态栏 | 底部单行 | 复用紧凑 `ms-statusbar`，展示后端、MKP 版本、当前 Markdown 状态与修订 |

响应式断点：1320px 收缩 Explorer/Inspector；1100px 隐藏常驻 Inspector 并通过工具栏按钮显示覆盖层（`narrowInspectorShown`）；840px Rail 收窄与头图调整。验收在 1600/1280/960 宽度下测试无横向滚动、Explorer ≥ 200px、内容区 ≥ 400px。

## 主题行为

- 首次加载读取共享设置或 `prefers-color-scheme`；切换主题写入共享 localStorage 并广播 `storage` 给另一原生窗口。
- 编辑器通过 `EditorView.contentAttributes` 的 `data-editor-theme` 与 CodeMirror `HighlightStyle` 引用的 CSS 变量跟随深浅主题（`editor-adapter.setTheme`）。
- 截图由真实 Electron 窗口捕获，不使用原型截图冒充。
