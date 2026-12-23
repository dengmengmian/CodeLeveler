# Workspace Shell

## 组件树（运行时 DOM 摘要）

```text
body.ms-window (#mindspace-root)
└── .ms-shell (data-theme)
    ├── .ms-rail
    │   ├── CL 标识按钮
    │   ├── .ms-rail-items：知识首页 / 知识图谱 / AI 审核 / 设置与维护
    │   ├── 主题切换按钮
    │   └── 设置按钮
    ├── .ms-body
    │   ├── .ms-explorer（可收起）
    │   │   ├── Space 名称/搜索/新建笔记/导入资料/知识首页
    │   │   ├── 目录树（系统目录+自定义，展开折叠）
    │   │   └── 状态栏
    │   ├── .ms-workspace
    │   │   ├── .ms-toolbar（返回/前进/面包屑/编辑或完成/搜索/Inspector 切换）
    │   │   ├── .ms-tabs（多标签 + dirty 圆点 + 关闭）
    │   │   ├── .ms-banner-host（保存/冲突/断线/未知结果提示，可关闭）
    │   │   └── .ms-content（当前视图）
    │   ├── .ms-inspector（可收起/窄屏覆盖）
    │   └── .ms-statusbar
```

宽度/高度由 CSS 变量控制：Rail 62px、Explorer 254px、Inspector 290px、Toolbar 49px、Tabs 41px；核心内容区域始终优先，两侧面板可收起。

## 文件树与 Space

- `QueryMindSpace` 提供真实 `spaces/counts/directories/recent_nodes`；当前选中 space 通过 `space_id` 携带到命令。
- `buildDirectoryTree(nodes, assets, prefix)` 去掉顶层目录前缀，嵌套子目录，合并资源条目；`sortDirectories` 保证标准目录 `00-Inbox … 90-Templates` 靠前，自定义目录正常显示。
- 目录名显示中文友好标签（`canonicalDirectoryLabel`），底层路径保持英文。
- 搜索使用 `search_mind_space`（200ms debounce，带 query_id 关联）；结果可直接打开。
- 加载节点分页有界 `list_mind_space_nodes`（limit/offset/directory）；目录展开触发对应分页加载；空/错误/无权限/非活跃后端显示明确状态卡片，不吞错。
- 当前文件高亮 `.ms-tree-row.active`；已关闭/遗忘资源仍可显示不可用状态。

## 多标签与关闭保护

- `createTab(type,id,title)` / `tabKeyFor` 定义 `home/note/asset/graph/reviews/maintenance` 统一 Tab。
- `same tab` 激活/重新加载权威内容；`note`  reload 只在不 dirty 时刷新草稿，dirty 时保留本地内容并标 `externalChanged`。
- `closeTab` 对 dirty note 使用 `confirmDialog`：取消保持 Tab；确认关闭后 Tab 移除并持久化。
- 打开多个笔记/资料/图谱/审核会按实际查看历史 push；关闭当前 Tab 选择相邻活跃 Tab。

## 独立窗口外壳

- `body.ms-window` 使用 `height:100vh` 布局、无圆角/无聊天 shell 外边距；`mindspace.html` CSP 限制 `script-src 'self' 'wasm-unsafe-eval'`、`connect-src 'self'`、`worker-src 'self'`，不加载远程资源。
- macOS `hiddenInset` + `vibrancy:'sidebar'` 使原生窗口与聊天窗口视觉语言一致；Windows/Linux 使用白色底和品牌图标（源码运行）。
- 搜索/切换快捷键：`⌘K` 聚焦 Explorer 搜索，`⌘S` 保存当前编辑笔记，`⌘E` 阅读/编辑切换，`⌘W` 关闭当前 Tab（dirty 仍确认），`Esc` 收起 Inspector（输入框内不拦截 Esc），`⌥←/→` 历史。
- 窗口关闭后主进程保存 bounds（去抖 280ms + close 立即），下次打开按保存值恢复；已最小化/全屏时不覆盖保存值。

## 关键验收

`workspace_shell`、`workspace_three_column_layout`、`graph_rail_position`、`canonical_and_custom_directories`、`active_file_highlight`、`explorer_search_note`、`navigation_directory_preserved`、`history_back_to_previous_note`、`history_forward`、`dirty_tab_close_guard`、`dirty_tab_close_cancelled_keeps_tab`、`responsive_960_compact`、`keyboard_cmd_k_search`、`keyboard_escape_toggles_inspector`、`mindspace_window_bounds_restored` 等均在真实 Electron 中通过。
