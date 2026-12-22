# Real Desktop Acceptance（R4）

## 1. 环境

- 真实 Electron + 真实 Runtime bridge + 真实本地 state/Vault，全部使用隔离临时 HOME/Vault；不访问用户真实 Vault，不读取真实私人文档；不替换 `/opt/homebrew/bin/leveler`。
- 真实 fixture 脚本位于 `products/codeleveler/desktop/scripts/`：
  - `r4-resource-fixture.mjs`：真实 Electron IPC + 文件对话框受控替换/受控导入 + 确定性 Scripted Organizer Provider。
  - `r4-mindspace-real.mjs`：真实 Electron + 真实 DeepSeek Provider。

## 2. 真实 Electron fixture 验收（`evidence/desktop-r4-fixture/`）

`desktop-r4-fixture-run.log` + `r4-fixture-evidence.json` + 截图：

| 项目 | 结果 | 证据/说明 |
| --- | --- | --- |
| 资料 tab 导入 PDF/TXT/DOCX/PNG | PASS | 真实文件经 `import_mind_space_asset`；`04-Resources/Assets/ast_.../filename` 保留原名 |
| 原件预览（图片） | PASS | `<img>` `complete=true, naturalWidth=64, naturalHeight=48`（真实 PNG） |
| PDF 原件预览 + 提取页 | PASS | `<embed>` 原件视图与页码提取内容分开展示 |
| DOCX 提取视图标记 | PASS | UI 明确“提取内容视图（DOCX）”，无页码/无原件排版伪造 |
| 资料搜索 grounding | PASS | 命中 `第 1 页` + ALPHA_R4_PDF 片段、page/source/chunk |
| 资料提案 lineage | PASS | Proposal 带 source_ids、宿主 Observation、页码 |
| 证据跳转 | PASS | 从 Proposal/Source 证据行跳转资料原件并高亮第 1 页 chunk |
| 批准/提交 | PASS | Vault 写入 `03-Knowledge/资料部署结论.md`，含真实页面结论 |
| 相关节点 | PASS | 详情显示关联节点并可跳转 |
| 遗忘 | PASS | 确认后托管原件文件删除、资料行消失 |
| Reload 持久化 | PASS | renderer reload 后资料列表/详情恢复 |
| `page_errors` | PASS | `[]`；`passed=true` |

## 3. 真实 Electron + 真实 Provider 验收（`evidence/desktop-real/`）

- 见 `real-provider-acceptance.md` 与 `evidence/desktop-real/r4-real-evidence.json`：`passed=true`、真实模型 Organizer 提案、证据跳转、提交、搜索、真实新 Session recall、reload 持久化、`page_errors=[]`。
- 页面真实状态截图：`evidence/desktop-real/` 中导入/提案/证据/搜索/Recall 截图（PNG）。

## 4. 交互/异常状态覆盖

- UI 明确区分：加载中、空列表、搜索无结果、解析失败（`text_unavailable`/`failed`）、外部未授权、原件缺失/变更、禁用/错误 banner、确认遗忘 dialog。
- 搜索/查询使用 `query_id` 关联与未知/超时状态管理；不自动重放用户动作。
- 键盘/焦点/长内容：列表/详情/片段在既有 knowledge pane 的滚动/overflow 样式中工作；REM 长文档/表格片段有界；不截断证据跳转。
- IPC 安全测试：`desktop/test/security.test.mjs` 32/32 PASS；Node 全套 421/421 PASS；Desktop build/check 通过。

## 5. 未验项

- 未在真实用户 Vault 或真实已安装 Homebrew 二进制上运行（按要求隔离测试与不替换安装）；最终主线验收另见 `acceptance-matrix.md`。
- Windows/Linux 真实 Desktop 未验证。
