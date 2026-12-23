# Desktop 产品化与真实 Desktop 验收

## 结论

Desktop 已具备普通用户完成 MindSpace 日常闭环的图形化入口：知识浏览/搜索/编辑/版本恢复/审批提交/图谱、资料与视觉 OCR 人工确认、Token 与成本（lane/provider/model/时间范围/费用未知语义）、备份创建/校验/恢复预检/恢复执行/displaced 保护、后端启用/回滚与阻断原因展示。真实 Electron + bridge + Runtime + 真实 DeepSeek Provider 全流程 PASS（`passed=true`，`page_errors=[]`）。首次初始化 Space 与 `[mindspace]` 路径配置仍为 CLI/配置文件步骤（见 `remaining-gaps.md`），Desktop 负责切换/日常运维，不把“首次部署”伪装成已完成。

## 新增/修复的产品面

| 区域 | 实现 | 位置 |
| --- | --- | --- |
| Runtime 维护命令 | `QueryMindSpaceBackups`、`CreateMindSpaceBackup`、`VerifyMindSpaceBackup`、`PreviewMindSpaceRestore`、`ApplyMindSpaceRestore`、`QueryMindSpaceCutover`、`ApplyMindSpaceCutover`、`QueryMindSpaceUsage` 及对应 typed events | `leveler-client-protocol`、`leveler-app/src/mindspace/maintenance.rs`、`interactive.rs`、`desktop_bridge.rs` |
| 领域职责 | Cutover 从 CLI 下沉到 `leveler-app::mindspace::cutover`；backup/restore 复用 capability；usage 复用 `model_requests` 账本新增 `summarize_usage` | 不新增第二套实现 |
| 桌面安全边界 | 新命令加入 `security.cjs` 白名单与逐字段校验、bridge envelope 校验；direction 必填、backup id/时间戳有界 | `desktop/src/security.cjs`, `desktop_bridge.rs` |
| Token 与成本页 | Agent 主任务 / Capture / Dream-Organizer / Vision-OCR / 其它 lane 汇总；Input/Output/Cached/Reasoning/Fresh Input；请求/失败/未计量/重试/耗时；Provider/Model 分组；今天/7天/30天/全部；费用仅在已计价请求上估算，未配置定价显示“未知” | `desktop/src/knowledge.mjs` |
| 备份与恢复页 | 创建备份、列表、逐条校验、恢复预检（替换/移位复选框、Forget 复活显式允许、磁盘/目标/阻断原因）、破坏性确认对话框、恢复执行与 displaced 路径/告警展示 | 同上 |
| 后端切换 | 当前生效后端、配置路径、MindSpace 开关、Vault/State/Space、索引状态/待处理项/活跃 lease、Legacy/MindSpace 数据保留说明、阻断原因、显式确认、启用与回滚 | 同上 |
| 空/错/加载/执行中状态 | 查询超时、恢复/备份/切换执行中标签与不可自动重放提示；长任务结果未知提示 | 同上 |
| 响应式与主题 | 表格横向滚动容器、卡片 grid、960×600 / 1280×800 / 1600×1000、深/浅主题截图与溢出断言 | `styles.css`, `r51-mindspace-desktop.mjs` |

## 真实 Desktop 验收（R5.1 脚本）

脚本：`products/codeleveler/desktop/scripts/r51-mindspace-desktop.mjs`
环境：隔离 HOME/Vault/state 与 workspace 分属两个独立临时根（workspace 为 OS 临时目录 `realpath` 规范化路径），真实 `deepseek/deepseek-flash`，真实 Electron + bridge + Runtime 二进制。证据：`evidence/desktop-real/r51-real-evidence.json` 与截图（早期修复前/英文配置候选证据归档在 `evidence/desktop-real-prefix/`，不替代本最终结果）。

已完成步骤：

1. 初始 `[mindspace].enabled=false`（Legacy Memory 生效、Legacy sentinel 存在）；Desktop 知识空间仍显示 `备份与切换`、`Token 与成本` 两 tab，切换预检通过且 MindSpace 已初始化/索引 ready。
2. 通过 Desktop 点击“启用 MindSpace”并在确认对话框确认；等待运行结果与可观察配置 `enabled = true`；Mindspace 全部 9 tab 出现；Legacy sentinel 未变。
3. 两次真实 Coding Task（中/英文）产生 Capture → Dream → Organizer Proposal；Desktop 审批中心显示证据与 Diff；批准并提交应用；Vault 文件包含两个随机代号。
4. 新 Session 无历史，真实模型回答召回两个代号（`recall_answer_contains_zh/en=true`）。
5. 备份 tab：创建备份（`bk_...`）、校验显示“完整有效”；随后用 Desktop 笔记编辑器新增恢复后应被移除的笔记。
6. 恢复预检：默认 `replace_existing=false` 被阻断；勾选“替换/移位现有”后预检变为“可恢复”；确认对话框后执行恢复并重建索引；恢复结果 `state_db_ok=true`、displaced Vault 保留恢复前新增笔记、恢复后 Vault 不包含该笔记。
7. Token 与成本 tab：真实 ledger 显示 12 requests / 74,279 input / 2,058 output / 20,224 cached / 54,055 fresh input / 538 reasoning / 12 priced；lane 含 round（8）、memory_capture（2）、memory_dream（2）；provider `deepseek`、model `deepseek-flash`；configured pricing 下展示估算金额 $0.0109（10,889 micro-USD）与免责声明；切换“今天”范围后重新查询。
8. 960×600 / 1280×800 / 1600×1000 × 深/浅主题截图与横向溢出检查 `doc=0, page=0`。
9. Desktop 点击“回滚到 Legacy Memory”并确认；配置 `enabled=false`、Legacy sentinel 保留、MindSpace Vault 保留；UI 自动收敛为 2 tab。
10. Desktop 再启用 MindSpace；配置 `enabled=true`、UI 恢复全部 tab；1600×1000 与 1280×800/960×600 深浅主题截图与横向溢出断言均 `doc=0,page=0`。
11. `page.reload()` 后重开会话/知识空间：后端为 MindSpace、备份列表仍包含该备份、Token 页可读、搜索仍命中代号（`reload_persistence=true`）。

**验收脚本误报修复（非产品缺陷）**：一次 post-merge 复跑中，`r51-mindspace-desktop.mjs` 的文案匹配把已应用的 `create_relation` 证据文本误判为待审批 VECTOR 提案，未找到“批准/提交应用”按钮却继续等待 Vault 写入，导致假失败（`evidence/desktop-real-harness-failure.json`、`.log` 保留）。修复脚本要求命中提案必须存在可操作按钮（批准或提交应用）后再行动；同次页面本身显示 VECTOR 提案为 pending、证据正常。修正后复跑通过（EXIT=0, `passed=true`）。

继承的真实 Desktop 证据：R3（知识提案/召回/图谱）、R4（PDF 资产证据链）、R4.1（图片/扫描 PDF OCR + 人工修正 + CAS 冲突 + 持久化）；其基线证据见 `evidence/desktop-r3|r4|r41/`，本轮最终候选重新执行的 R5.1 证据为上方 `desktop-real`。

## 边界与未覆盖

- Desktop 首次配置/`mindspace init` 仍需 CLI；Desktop 负责之后所有日常操作与切换。
- Desktop UI 文案为仓库现有中文 UI（`renderer.mjs` 硬编码 `locale: 'zh'`）；知识内容与召回支持中/英文，但界面本地化英文未在本轮新增。
- 备份/恢复是长阻塞操作，有执行中与超时未知态展示，但没有分阶段进度条/取消（capability restore 原子 staging，不存在安全中断点）。
- 真实环境并发编辑冲突、外部 Markdown 批量编辑见 Obsidian 专项；Desktop 内与外部编辑器同时修改同一笔记的冲突由现有 CAS 拒绝（R4.1 已验）。
