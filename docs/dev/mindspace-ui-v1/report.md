# MindSpace UI V1 总报告

## 目标与结论

把原有七个管理 Tab 的知识空间页面重构为独立原生 Electron 窗口中的 Obsidian 式知识工作区：浏览项目/知识/资料、CodeMirror 6 源码编辑、真实 PDF/图片/DOCX/TXT 阅读、OCR/Vision 对照、全局/局部图谱、AI 审核、上下文 Inspector，并保留 R5.1 Usage/Backup/Cutover/Health 的次级维护入口。已确认的 v0.2 内部布局、图谱固定入口与删除三个正文重复按钮均保留。

**结论（UX Refinement & Final Closure 更新）：分支内实现、真实 Electron/Runtime 验收、UX 审计与边缘闭环完成并已本地提交（`49ebea43`、`ead6fd5e`）；已同步 R5 Final 后 main 历史 `ba50abb2`。** 因 main 工作区存在其他任务未提交修改，UI V1 未合入 main；本分支未 Push/Tag/Release/替换安装。总体 `OVERALL_UI_V1 = PARTIAL`（精确 10k Electron 夹具未完成 + main 集成受阻）。详见 `final-closeout-report.md` 与 `final-closeout-matrix.md`。

## 已实现范围

| 区域 | 实现 |
| --- | --- |
| 原生窗口 | 主进程 Window Manager、独立 BrowserWindow、最小权限 preload、复用/聚焦、关闭互不影响、菜单与 `⌘⇧M` 直接入口、bounds/session 持久化、启动/退出/重启生命周期 |
| Workspace Shell | 62px Rail（MindSpace/图谱/审核/维护/设置/主题）、254px 文件树与 Space、多标签（home/note/asset/graph/reviews/maintenance）、右侧 290px Inspector、历史返回/前进、响应式 1320/1100/840 |
| Editor | 自有 `editor-adapter.mjs` 封装 vendored CodeMirror 6；Markdown 高亮、阅读/编辑切换、格式栏、选择/光标/滚动保存、未保存状态、CAS 冲突、修订恢复、Wikilink 渲染与跳转 |
| Reader | PDF.js 6.5.438 真实 canvas 渲染（页码/跳转/缩放/适应、worker/cMaps/字体/wasm/ICC 本地协议服务）、图片缩放/平移、DOCX 提取结构、TXT 行号/搜索；OCR/Vision 显示标注 `model_derived`，保留原件证据与 Source 深链 |
| Graph | 真实 Node/Relation/Wikilink/Source 数据；全局有界加载 240/480 上限、局部焦点环、类别/关系类型/节点类型筛选、搜索、缩放/拖动、节点/来源详情、>160 节点简化降级、虚线来源边与方向箭头 |
| Review / Inspector | 提案与 Attention 列表/筛选/状态、Diff、证据与来源打开、批准/拒绝/暂缓/恢复/提交/重新评估/冲突保留；Inspector 关联/来源/历史与 AI 建议非阻塞提示 |
| R5.1 | 通过复用 `knowledge.mjs` 的 embedded 投影提供 Token 与成本、备份创建/校验/恢复预检、Cutover/Rollback、健康/自动提交/布局/设置入口 |
| 工程 | 新增 CodeMirror/pdfjs exact 依赖、vendor 构建脚本、第三方 Notices、store 纯函数单测（436 Desktop tests）、104-check 真实 Electron 验收与 41-check UX closure 脚本、Before/After 截图与 JSON 证据；UX 精简见 `ux-audit.md`/`action-inventory.md`/`copy-simplification.md`/`visual-before-after.md` |

## 关键工程决策

1. **独立窗口而不是替换聊天内容**：`openPage('knowledge')` 改为调用 `api.openMindspace()`；聊天 renderer 不再挂载知识页面，但保留旧 `createKnowledgeSpace` 实例仅用于事件计数/维护嵌入的兼容入口。
2. **单一 Runtime 真源**：主进程只在启动时创建一个 `Bridge`；MindSpace 的 `deliver` 经 `validateMindspaceEnvelope` 和 `mindspaceSessionId` 绑定后走同一 `bridge.request('deliver')`。不新增 SQLite/Vault 访问路径。
3. **UI 状态独立**：工作区快照按 session 存 localStorage（tabs/history/panels/expanded/graph 筛选/最多 16 篇草稿，每篇 300k 字符、总 1.5M 字符上限）；主题共享已有设置键并跨窗口 storage 同步。
4. **原生窗口安全边界**：`sandbox:true`、`contextIsolation:true`、`nodeIntegration:false`、自定义协议 allowlist + 路径约束、CSP 禁止外连；`will-navigate`/`window.open` 拒绝；IPC 校验发送者 frame URL 与主 frame。
5. **Main 进程拥有的窗口状态**：`mindspace-session.json` 仅接受 128 字符内安全 ID；`mindspace-window.json` 校验数字、最小尺寸与可见区域；退出检查按顺序查询两个窗口，避免共享 IPC 结果槽竞态。
6. **不改变 Rust Runtime/Protocol**：本次仅 Desktop 前端与主进程接线，没有新增协议字段，没有修改 Memory/Capture/Dream/Backup/Cutover 业务状态机或 Rust Commit Authority。

## 缺陷与修复记录

| 问题 | 根因 | 处理 |
| --- | --- | --- |
| 关闭/重启 MindSpace 后草稿恢复页停留在“正在读取” | `applyNodeDetail` 在 dirty 分支未 bumpView，已恢复草稿视图不刷新 | dirty/内容变化时 bumpView，验收覆盖重启恢复与再保存 |
| 从 Rail 打开图谱/审核后无历史可返回 | 激活 Tab 未 push history | `activateTabInternal(..., {push:true})`，添加返回/前进断点 |
| 局部图谱显示全 Space 节点 | `buildLocalGraph` 未限制邻接 | 仅保留焦点+邻接+来源 stub，局部自动选中焦点，单测锁定 |
| 首次打开知识空间不再是内嵌页后 Sync/菜单入口失效 | Chat 内知识渲染被移除，Main 设置菜单项绑定旧窗口 | 重建应用菜单（MindSpace 子菜单、主窗口入口、设置打开主窗口） |
| 关闭聊天后整个应用退出 | `window.on('closed')` 无条件 `app.quit()` | 仅关闭聊天时保留 MindSpace 与 Bridge；无窗口时由 `window-all-closed` 退出 |
| 退出时未保存草稿提示丢失、取消后窗口消失 | 两窗口 quit inspection 复用单个结果槽，`Promise.all` 并发覆盖 | 顺序 `inspectChatQuit` → `inspectMindspaceQuit`；无窗口时直接设 `quitApproved` |
| 维护视图 R5.1 健康查询超时 | MindSpace 窗口未把 Runtime 事件/连接/会话转发给 embedded knowledge 实例 | `mindspace-window.mjs` 同步转发 events/connection/session |
| 自有原生窗口快捷键无效 | 原先快捷键绑定在聊天 renderer | `mindspace-window.mjs` document keydown 转发 `workspace.handleKeydown` |
| 重启后草稿保存出现重复 frontmatter（验收输入异常） | 验收脚本用 Playwright `keyboard.insertText` 一次注入含多个换行的文本，CodeMirror 在 CDP Input.insertText + 虚拟滚动极短窗口下少接收换行（复现 diff: 684→718 而非 720，删除/丢失两个换行）；真实逐次 Enter/单行输入路径无此问题 | 验收改用 Enter×2 + 单行 insertText + Enter；新增 `restored_frontmatter_remains_valid` 断言 |
| 会话切换时旧 session 草稿/定时 persist 可能写入新 key | `persist()` 动态读当前 session，`loadSessionState` 未清 persistTimer/未 flush 旧状态 | `persistFor(sid)`，切换前清理定时器并按 `state.sessionFor` 落盘；Desktop 单测补草稿持久化 |
| 全局图谱选中节点后拖拽/缩放偶发无响应 | 选中触发的节点详情查询返回后无条件 `bumpView('graph')`，正在拖拽时重建图谱 DOM 丢失指针捕获；仅全局 Inspector 需要详情，不改变画布 | 详情到达仅在局部图谱 focus 节点变化时 bumpView；全局只刷新 Inspector，验收 `graph_zoom_and_pan` 稳定 PASS |
| 全局图谱底部节点被提示/缩放浮层遮挡 | help/zoom 绝对定位覆盖在画布底部，浮动节点可能与卡片重叠（用布局收缩修复会挤压算法导致节点互叠） | 将 help 与缩放控件移到画布下方独立 `.ms-graph-footer`，画布不再被遮挡，`layoutGraph` 保持原动力学边界；单测/截图复核 |
| 全局图谱节点卡片相互覆盖 | 力导向只按中心点排斥，148×52 卡片可能重叠 | ≤80 节点后处理按中心最小间距 162×66 做确定性碰撞分离并限制在画布内；单测断言 + 400 组随机 ID 布局 fuzz 残余 <1px；>80 节点依赖有界/简化降级 |
| 旧内嵌 CSS `.mindspace-open` / `.mindspace-host` 孤儿 | 架构修订前的残留 | 已从 styles.css 清理 |

## 已知限制与未验证项

- 参考目录缺少 `pdf-reader.png`/原始 ZIP；无法做该张参考截图的像素级对照（见 `visual-before-after.md`）。
- 未运行真实外部 Provider（视觉/对话）评测；真实 Electron 验收使用隔离本地 SSE fixture；Rust 真实 Provider 能力沿用 R5 Final 证据。
- 跨平台仅 macOS 实测；Windows/Linux 保留可移植代码路径但未运行。
- 旧 R3/R4/R4.1/R5.1 Desktop 脚本保留为历史文件未重写为独立窗口 DOM；业务场景由新 acceptance/closure 迁移覆盖，见 `legacy-e2e-migration.md`。
- R5 Final（`a27acb62`/`ba50abb2`）已合并进本分支（`643b2c0a`/`cbb1bbd7`）；但 main 工作区存在其他并行任务未提交修改，**LOCAL_MAIN_INTEGRATION = BLOCKED**，未覆盖/reset/stash 任何并行改动，未在 main 上运行最终验证。
- 精确 10,000 节点真实 Electron 图谱夹具未完成（305 节点验证同一有界/降级路径）；Attention 其余子动作、全平台快捷键矩阵未逐项自动化；Reader 部分 Runtime 英文诊断原因保留。
- UX 收尾后的最终交付状态/测试/截图/失败记录见 `final-closeout-report.md`、`final-closeout-matrix.md`、`evidence/EVIDENCE.md`。
