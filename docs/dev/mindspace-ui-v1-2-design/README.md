# MindSpace UI V1.2 设计专项 · 文档索引

**状态：IMPLEMENTATION COMPLETE（设计/原型）/ VALIDATION COMPLETE（原型与当前基线 Electron 审计）/ COMMITTED（设计分支）/ NOT INTEGRATED / USER_DESIGN_SIGNOFF = PENDING / UI_V12_PRODUCTION_STARTED = NO。**

| 文档 | 内容 |
| --- | --- |
| [design-audit.md](design-audit.md) | 当前真实 Electron、v0.2 参考原型、v0.3 原型的差距审计与 A01–A14 问题清单 |
| [markdown-rendering-gaps.md](markdown-rendering-gaps.md) | 当前 Markdown Renderer 语法、安全、排版、交互缺口与证据 |
| [editor-experience-gaps.md](editor-experience-gaps.md) | 当前 CodeMirror 6 编辑体验、Frontmatter、保存与模式切换缺口 |
| [action-inventory.md](action-inventory.md) | 全量 Action Inventory、重复操作清理与区域职责归属 |
| [prototype-v03-spec.md](prototype-v03-spec.md) | v0.3 交互原型规格：布局、模式、组件、图谱、文件操作、响应式与无障碍 |
| [renderer-selection.md](renderer-selection.md) | Markdown / YAML / 高亮方案选择、许可证、安全边界与替代方案评估 |
| [interaction-contract.md](interaction-contract.md) | 三模式同源、标题 / Properties 无损、自动保存、CAS 冲突、导航与文件操作契约 |
| [production-implementation-plan.md](production-implementation-plan.md) | UI-V1.2-R1–R6 正式实施方案、复用 / 退役清单、依赖、测试与风险 |
| [acceptance-matrix.md](acceptance-matrix.md) | Final Gate 矩阵、证据索引、未验证项与用户确认清单 |
| [evidence/](evidence/) | 当前真实 Electron 证据、原型验收 JSON、日志、截图清单 |
| [audit/verify-prototype.mjs](audit/verify-prototype.mjs) | 可复现的原型自动验收脚本 |

设计包公开目录：[`docs/design/mindspace-ui-v1-2/`](../../../design/mindspace-ui-v1-2/README.md)（离线原型、fixtures、截图、决策与许可证）。

## 身份与验证摘要

| 项 | 值 |
| --- | --- |
| 历史 Final main / Validated source | `4d6ae85c4fb0c2d54b8612fc584aa63f2bcbb2dc` / `c50c754c43e59c83b7ae97937c78c6e5a85c5f6b` |
| 当前 main（设计起点） | `4d6ae85c4fb0c2d54b8612fc584aa63f2bcbb2dc`（工作树干净，ahead 2） |
| 设计分支 / Worktree | `mindspace-ui-v1-2-design` / `CodeLeveler-mindspace-ui-v1-2-design` |
| 真实 Electron 基线复验 | HEAD `4d6ae85c` 源码 + debug Runtime `1.0.30 (4d6ae85c4fb0)` + Electron 44.5.1：V1.1 **68/68 PASS / 17 PNG / 0 error**；final visual **15/15 PASS / 40 PNG / 0 error** |
| 原型浏览器验收 | Chrome（Playwright）离线 `file://`：**95/95 PASS / 0 pageerror / 0 console error** |
| 截图矩阵 | v0.3 50+ 张（1600×1000 / 1280×800 / 960×600 × 浅 / 深色及交互状态）、v0.2 对照 6 张、当前 Electron 对照 8 张 |
| 正式产品源码 | **未修改**；原型、报告与样例在独立设计目录 / worktree |
| 仓库改动 | `docs/design/mindspace-ui-v1-2/` + `docs/dev/mindspace-ui-v1-2-design/`（设计交付）；不接入生产 |
