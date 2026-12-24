# 实现清单与责任归属

## 基线

- main: `b14512cf3b51ee2c930a67cf33eaf1065feaf37f`（Tree `404e6dc5fb2359ca362302e1acb37e540996a4f5`）
- Branch: `mindspace-ui-v1-1`；源码提交：`c50c754c43e59c83b7ae97937c78c6e5a85c5f6b`（Tree `e12e30a0a5afa780c77af90ffc1bba1927766787`）
- 未改动：MindSpace Knowledge Engine、Capture/Dream/Organizer、Proposal/Commit Authority、Provider Runtime、Legacy Memory、Coding Agent、R5 Backup/Cutover 后端、TUI/CLI。

## 逐文件改动

| 文件 | 类型 | 职责与改动 |
| --- | --- | --- |
| `products/codeleveler/desktop/src/mindspace/related.mjs` | 新增 | 纯函数关联实体聚合：稳定身份键（Space + Node/Asset ID）、按 `relation_id` 合并正式关系、Wikilink/Backlink 语义、方向/状态/Source、不可用目标判定、跨 Space 隔离 |
| `products/codeleveler/desktop/src/mindspace/workspace.mjs` | 修改 | Inspector `paintNoteRelated` 改为统一实体卡与关系详情/Source 跳转/选中高亮；Inspector Sources 增加关系引用来源占位与高亮；`emptyNoteState.frontmatterView`；进入/退出编辑重置视图；Inspector 状态字段 |
| `products/codeleveler/desktop/src/mindspace/frontmatter.mjs` | 新增 | 只读 Frontmatter 定位/保守 YAML 校验/摘要解析（原始偏移、CRLF 保留、非法状态） |
| `products/codeleveler/desktop/src/mindspace/editor-adapter.mjs` | 修改 | CM6 视图层 Frontmatter 折叠/展开/源码模式、摘要与告警 Widget、选区守卫、`setFrontmatterView/setFrontmatterExpanded/getFrontmatterState`、非法 YAML 强制源码 |
| `products/codeleveler/desktop/src/mindspace/note-view.mjs` | 修改 | 编辑格式栏「正文 / 完整源码」切换、Frontmatter 状态同步（`data-frontmatter-view/state`）、提示文案、adapter 生命周期 |
| `products/codeleveler/desktop/src/mindspace/store.mjs` | 修改 | `stripMarkdownFrontmatter` 复用只读 Frontmatter 解析器，阅读视图正确隐藏含注释/自定义字段的托管 MKP Frontmatter |
| `products/codeleveler/desktop/src/mindspace/review-view.mjs` | 修改 | 提案/待处理详情主体与 `.ms-review-actions` 固定操作区分层；动作顺序与 `data-action`；状态机/确认对话框/禁用逻辑保持 |
| `products/codeleveler/desktop/src/styles.css` | 修改 | Inspector 实体卡、关系 chip/详情/来源高亮；审核底部 sticky 操作栏与响应式；Frontmatter 摘要/告警/视图切换样式 |
| `products/codeleveler/desktop/src/main.cjs` | 修改（+2 资源名） | 渲染协议资源白名单新增 `mindspace/frontmatter.mjs`、`mindspace/related.mjs`（修真实 404 空白窗口） |
| `products/codeleveler/desktop/scripts/codemirror6-entry.mjs` | 修改 | 导出新增 `StateEffect`、`StateField`、`Decoration`、`WidgetType`（仅 adapter 使用） |
| `products/codeleveler/desktop/src/vendor/codemirror6.mjs` | 修改（生成物） | 由 `node scripts/build-vendor.mjs` 重新打包，版本不变 |
| `products/codeleveler/desktop/test/frontmatter.test.mjs` | 新增 | 6 项解析/摘要/非法/CRLF/块结构单测 |
| `products/codeleveler/desktop/test/mindspace-related.test.mjs` | 新增 | 4 项去重/方向/跨 Space/不可用目标单测 |
| `products/codeleveler/desktop/scripts/mindspace-ui-v1-1.mjs` | 新增 | V1.1 真实 Electron 验收：68 checks、17 screenshots、隔离 HOME/Vault/workspace + 本地 SSE Provider |

## 验证映射

| 改动 | 直接真实产品证据 |
| --- | --- |
| Inspector 去重与语义 | `mindspace-ui-v1-1.mjs` 的 `inspector_*` / `space_isolation_*` / `inspector_graph_relation_semantics_consistent`；`evidence/real-electron/v11-inspector-*.png` |
| 审核固定操作栏 | `review_*` 检查（50/300/1000 行、状态流、冲突、轮询、键盘、1600/1280/960 深浅色）；`evidence/real-electron/v11-long-diff-*.png` |
| Frontmatter 编辑体验 | `frontmatter_*` / `reading_view_*` / `external_frontmatter_*` / `cas_conflict_*` / `draft_restart_*`；`evidence/real-electron/v11-frontmatter-*.png` |
| 既有能力未回归 | `scripts/mindspace-ui-v1.mjs` 104 PASS；`mindspace-ux-closure.mjs` 42 PASS；`mindspace-final-visual.mjs` 15 PASS；Desktop unit 457 PASS |

## 工程约束检查

- 新依赖：无；仅重新导出已锁定 MIT CodeMirror 6 内部符号。
- 无生产 Mock；无直接 Vault 写入；无 SQL/Shell/HTML 注入面新增。
- `frontmatter.mjs` 无 DOM/运行时访问；`related.mjs` 纯函数；CM 类型仍封装在 adapter 内。
- 未修改用户主工作区、`/opt/homebrew/bin/leveler` 或真实 Vault；未 Push/Tag/Release。
