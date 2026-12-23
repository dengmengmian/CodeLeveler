# Desktop UI Evidence

所有截图来自真实 Electron 应用（非合成界面），隔离 HOME/Vault；证据目录 `evidence/desktop-real/`。

## 步骤与证据对照

| 步骤 | 断言/观测 | 证据 |
| --- | --- | --- |
| Legacy 模式可进入维护/用量 tab | 仅 2 tab；预检通过；显示当前后端 Legacy、Vault/State/Space 路径与数据保留说明 | `r51-01-legacy-cutover-1280x800.png`；`r51-real-evidence.json.inactive_state` |
| Desktop 启用 MindSpace | 确认对话框 → 结果 banner → 全部 9 tab；`config.toml enabled=true`；Legacy 数据不变 | `r51-02-enabled-1280x800.png`；`cutover_enable` |
| 真实 Coding Task 提案 | 审批中心列表出现 Live 提案；详情含证据与 Diff；批准/提交后写入 Vault | `r51-03-proposals.png`；`committed` |
| 新 Session 召回 | 回答含两个随机代号 | `recall_answer_contains_zh/en=true` |
| 备份校验 | 列表展示 `bk_1798012584_410f59c78de3`/空间/时间/11 文件 573.8 KB/格式；校验报告“完整有效”、checksum/state DB/space 通过 | `r51-04-backup-verified.png`；`backup` |
| 恢复与 displaced 保护 | 预检阻断→勾选替换→可恢复→确认恢复；displaced 目录保留新增笔记；恢复后笔记不存在；`state_db_ok` | `r51-05-restored.png`；`restore` |
| Token 与成本 | 总览卡 + lane 表 + Provider/Model 表；真实 12 calls / 74,279 input / 2,058 output / 20,224 cached / 54,055 fresh / 538 reasoning；费用估算 $0.0109 与免责声明；时间范围切换 | `r51-06-usage-1280x800.png`；`usage` |
| 响应式/主题 | 1600×1000、1280×800、960×600 × dark/light；全部 `doc=0,page=0` | `r51-usage-*.png`, `r51-maintenance-*.png`；`layout` |
| 回滚 | UI 结果 rolled_back；`enabled=false`；Legacy sentinel 与 MindSpace Vault 同时保留；tab 自动收敛 | `r51-07-rolled-back.png`；`rollback_text` |
| 再启用 | applied；`enabled=true`；全部 tab 恢复 | `reapply_text` |
| Reload 持久化 | 重载后重开：备份仍在、用量可读、搜索命中代号 | `r51-08-reload-persistence.png`；`reload_persistence=true` |

## 继承真实 Desktop 证据（本轮基线复跑，最终候选复跑记录见 `integration-and-cleanup.md`）

- R3：`evidence/desktop-r3/`（8 张截图 + `r3-real-evidence.json`，真实提案/审批/提交/召回/图谱/搜索/reload）。
- R4：`evidence/desktop-r4/`（4 张截图 + `r4-real-evidence.json`，真实 PDF 资产、提案、证据跳转、搜索/reload）。
- R4.1：`evidence/desktop-r41/`（9 张截图 + `r41-real-evidence.json`，真实图片 OCR、扫描 PDF OCR、文本层 PDF 跳过、理解、人工修正持久化、CAS 冲突、reload）。

## UI 真实缺陷修复记录

- 非 MindSpace 后端不可进入维护/用量 tab → 修复，台账见 `implementation-ledger.md`。
- 状态轮询自激导致真实 Electron 点击不稳定 → 修复（总览/用量/维护不被状态事件反向触发）。
- 切换卡片开关/路径使用错误字段或投影空值 → 改为 cutover 权威状态。
- `[object HTMLSpanElement]` 元信息渲染 → `metaRow` 正确构建节点。
- 方向值 `to_mindspace` 与 serde `to_mind_space` 不一致 → 以 Schema 为准修正客户端/校验器并强制必填。
