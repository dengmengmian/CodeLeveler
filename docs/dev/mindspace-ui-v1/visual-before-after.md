# 视觉 Before / After 对照（v0.2 参考 · 真实 Electron）

## 基线与取证方法

| 项目 | 说明 |
| --- | --- |
| 设计参考 | `docs/design/mindspace-ui-v1/`（用户认可的 v0.2 原型；字节与 SHA-256 见 `SHA256SUMS` 与 `evidence/EVIDENCE_MANIFEST.json`） |
| 参考缺口 | 用户提供并归档的参考目录中 **不存在 `pdf-reader.png`**；原文任务提及的原始 ZIP 不在当前目录。未伪造任何参考文件或原型截图。 |
| Before | 基线源码（R5 Final 已同步的候选 `mindspace-ui-v1`）运行 `scripts/mindspace-ui-v1.mjs`，`evidence/ux-before/acceptance-before.json` 为 96 checks PASS，截图 16 张在 `evidence/ux-before/`。 |
| After | 同一真实 Electron + 真实 debug Runtime + 共享 Bridge + 隔离 HOME/Vault/profile + 测试 SSE Provider 夹具，运行更新后的 `scripts/mindspace-ui-v1.mjs`（104 checks PASS，19 张截图，`evidence/ux-after/acceptance.json`）与新增 `scripts/mindspace-ux-closure.mjs`（41 checks PASS，17 张截图，`evidence/final-electron/`）。 |
| 截图真实性 | 所有 Before/After 图均来自真实 Electron `BrowserWindow` 的 Playwright `page.screenshot`，没有加载原型 HTML 冒充产品截图。 |

> 命名说明：验收脚本历史文件名保留 `-1280` 约定；其中 launch 阶段默认窗口实测为 1600×960 CSS（2× 输出 3200×1920），与 Before 基线完全同尺寸。响应式矩阵在 After 已按任务契约修正为 1600×1000、1280×800、960×600 并等待真实 `innerWidth/innerHeight`；Before 基线脚本旧矩阵为 1600×900、1280×800、960×640，因此矩阵中的 1280×800 一对尺寸完全一致，1600 与 960 的 Before 高度不同，已如实记录，不重命名/不伪造 Before 图。

## 同分辨率/同主题/同数据/同状态配对

| 状态 | Before 文件 | After 文件 | 尺寸（物理） | 主题 | 观察结论 |
| --- | --- | --- | --- | --- | --- |
| 首页 | `ux-before/v1-workspace-home-light-1280.png` | `ux-after/v1-workspace-home-light-1280.png` | 3200×1920 | light | 去掉重复入口/后端路径卡；最近使用与概览双栏，统计 6 项；首页不再显示无关 Inspector |
| 笔记阅读 | `v1-note-light-1280.png` | `v1-note-light-1280.png` | 3200×1920 | light | 标题下仅一行状态/路径/更新时间；无正文重复按钮；Inspector 三条 tab |
| PDF 默认 | `v1-pdf-reader-light-1280.png` | `v1-pdf-reader-light-1280.png` | 3200×1920 | light | Reader 顶部只留标题/元信息 + 更多菜单；PDF 画布默认占满，无对照面板 |
| PDF 对照 | —（Before 无独立对照态；旧态面板常驻） | `v1-pdf-comparison-light-1280.png` | 3200×1920 | light | 新增按需“对照/收起对照”；对照面板仅此时出现 |
| 编辑 | —（Before 无独立编辑器态截图） | `v1-editor-light-1280.png` | 3200×1920 | light | 新增验证：完整 CodeMirror 6 编辑态，保存/完成/未保存状态清晰 |
| OCR 同意 | `v1-ocr-consent-1280.png` | `v1-ocr-consent-1280.png` | 3200×1920 | light | 同意弹窗与风险说明保留 |
| 图片 OCR | `v1-image-ocr-light-1280.png` | `v1-image-ocr-light-1280.png` | 3200×1920 | light | 结果仅标 `model_derived` 与必要元信息，去掉多余 meta 行 |
| 审核已应用 | `v1-review-applied-light-1280.png` | `v1-review-applied-light-1280.png` | 3200×1920 | light | 审核列表行中文化，详情标题简洁，技术字段折叠，按钮唯一 |
| 来源深链 | `v1-committed-note-source-1280.png` | `v1-committed-note-source-1280.png` | 3200×1920 | light | 对照/来源入口集中 Inspector |
| 局部图谱 | `v1-local-graph-light-1280.png` | `v1-local-graph-light-1280.png` | 3200×1920 | light | 图谱顶部重复标题移除，帮助/缩放位于画布外 footer |
| 维护入口 | `v1-maintenance-light-1280.png` | `v1-maintenance-light-1280.png` | 2240×1520（同 Before） | light | 移除 eyebrow/长说明/重复刷新，嵌入卡片紧凑、键值不再出现 132px 空白 |
| 工作区 1280 light | `v1-workspace-light-1280.png` | `v1-workspace-light-1280.png` | 2560×1600 | light | 三栏稳定；无横向溢出 |
| 工作区 1280 dark | `v1-workspace-dark-1280.png` | `v1-workspace-dark-1280.png` | 2560×1600 | dark | Graphite 深色 token 一致 |
| 图谱 1280 light | `v1-graph-light-1280.png` | `v1-graph-light-1280.png` | 2560×1600 | light | 画布无遮罩文字；帮助为可展开 `?` disclosure |
| 图谱 1280 dark | `v1-graph-dark-1280.png` | `v1-graph-dark-1280.png` | 2560×1600 | dark | 深色图谱边/节点对比度保留 |

## 响应式矩阵（After 任务契约尺寸）

| 尺寸（CSS） | 物理输出 | Light | Dark | 溢出/布局断言 |
| --- | --- | --- | --- | --- |
| 1600×1000 | 3200×2000 | `v1-workspace-light-1600.png` | `v1-workspace-dark-1600.png` | Inspector 常驻；无页面横向滚动 |
| 1280×800 | 2560×1600 | `v1-workspace-light-1280.png` | `v1-workspace-dark-1280.png` | Inspector 常驻；无页面横向滚动 |
| 960×600 | 1920×1200 | `v1-workspace-light-960.png` | `v1-workspace-dark-960.png` | `responsive_960_compact`：Inspector 不挤占正文，Explorer 228px，内容区≥400px，页面无横向溢出 |

> 说明：Before 的 1600（3200×1800 = 1600×900）与 960（1920×1280 = 960×640）旧矩阵高度与最终契约不同；After 已按 Section 10 契约重新采集 1600×1000 与 960×600。对照结论以通用 Graphite 三栏/主题/溢出行为与 1280 同尺寸配对为据，未把不同高度的图宣称为逐像素一致。

## 新增边缘态截图（After only，1280×800）

`evidence/final-electron/` 17 张（全部 2560×1600）：

- 非活跃后端：`edge-legacy-light-1280.png`、`edge-legacy-maintenance-light-1280.png`、`edge-uninitialized-light-1280.png`、`edge-empty-vault-light-1280.png`
- 空间/权限/连接：`edge-unauthorized-space-light-1280.png`、`review-unknown-timeout-light-1280.png`
- 资料/OCR：`edge-external-unauthorized-light-1280.png`、`edge-external-permission-revoked-light-1280.png`、`edge-external-missing-light-1280.png`、`edge-ocr-failure-light-1280.png`、`edge-no-vision-light-1280.png`
- 审核/维护：`review-applied-light-1280.png`、`maintenance-backup-light-1280.png`、`maintenance-restored-light-1280.png`、`maintenance-reapply-light-1280.png`
- 大标签/图谱：`edge-large-tabs-light-1280.png`、`edge-large-graph-light-1280.png`

## UX 精简度量（可复核）

| 指标 | Before | After |
| --- | --- | --- |
| 真实 Electron acceptance checks / screenshots | 96 / 17（三栏/字体等旧检查） | 104 / 19（新增首页双栏、默认无对照、Inspector、简化 toolbar、图谱 disclosure、编辑器截图） |
| 探索器重复导航行 | 顶部 `知识首页` + 底部 `待确认建议` 2 行 | 0（统一由 Rail 承担） |
| 笔阅读 toolbar 重复操作 | `编辑` + `对照来源` | `编辑` 一个主入口；来源在 Inspector 来源 tab |
| 笔记空态重复按钮 | 正文内 `开始编辑` + toolbar `编辑` | 正文仅提示，无重复按钮 |
| Reader 顶部常驻按钮 | 重新解析 / 授权 / 遗忘 + 对照 | 仅一个 `更多操作` 溢出菜单 + 画布 bar 按需 `对照` |
| 图谱重复标题/常驻帮助 | 标题+副标题+常驻帮助文字+缩放浮层 | 无重复标题；`?` disclosure + 画布外 footer 缩放 |
| 审核原始 ID/hash/长按钮 | 常驻详情 + 长动作名 | 折叠进 `技术信息`；动作中文化；筛选为下拉框 |
| 首页快捷入口/后端元信息 | 4 个重复快捷按钮 + 路径卡 | 删除重复入口；保留最近/6 项静态概览 |
| 维护页抬头/说明/刷新 | eyebrow + 长说明 + 顶部刷新 | 仅标题 + 设置入口 + tabs；卡片自带刷新 |
| 960 横向溢出 | 0 | 0（contract 960×600 复验） |
| 真实 Electron 边缘/审核/Maintenance checks | 0（未覆盖） | 41 checks / 17 screenshots / 0 renderer errors |

## 人工复核结论

已人工查看上述 After 关键状态（首页、笔记、编辑器、PDF 默认与对照、图片 OCR、审核已应用、图库、维护、legacy/uninitialized/empty/unauthorized/permission-revoked/no-vision/unknown-timeout/大图等）确认：内容优先、Graphite 浅深对比一致、无新溢出、关键安全状态均可见且不依赖提示气泡。未将静态原型页面当作真实截图。