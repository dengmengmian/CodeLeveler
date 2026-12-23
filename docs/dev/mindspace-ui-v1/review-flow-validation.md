# 审核流程验收（真实 Electron）

## 覆盖方式

- 由 `scripts/mindspace-ux-closure.mjs` 在真实 Electron 原生 MindSpace 窗口、真实 Runtime/共享 Bridge、隔离 HOME/Vault 与测试 SSE Provider 上执行；每个提案由真实资产导入/观测/组织器工具调用产生，UI 动作走真实 typed protocol。
- 最终结果见 `evidence/final-electron/closure-evidence.json`（41 checks PASS，0 renderer errors；截图 `review-applied-light-1280.png`、`review-unknown-timeout-light-1280.png` 等）。
- 浏览器/前端没有任何本地伪造审批状态：所有状态字段来自 Runtime 返回的 Proposal/Issue/事件。

## 流程矩阵

| 场景 | 操作路径（真实 UI） | 断言 check | 结果与 UI 观察 |
| --- | --- | --- | --- |
| Defer（暂缓） | 从 `prop-defer.txt` 生成提案 → Rail 待确认建议 → 选中 `暂缓示例` → `暂缓` | `review_defer` | 详情状态变为 `已暂缓`；列表/详情一致 |
| Resume（恢复） | 同一提案点击 `恢复` | `review_resume` | 状态返回 `待确认`；操作按钮随状态重建 |
| Reject（拒绝） | `prop-reject.txt` 生成 `拒绝示例` → 选择 → `拒绝` → 确认 | `review_reject` | 状态变为 `已拒绝`；无残留冲突/错误 banner |
| 更新提案 → 批准 → 提交冲突 | `prop-update.txt` 生成对 `产品架构.md` 的更新提案；批准后外部追加 `外部并发修改 REVIEW_EXTERNAL_EDIT。`，等待 watcher reconcile，再点击 `提交应用` | `review_conflict_reported` | 提交返回冲突，详情显示冲突原因/差异，未覆盖人工内容 |
| 冲突保留人工版本 | 冲突界面点击 `保留人工版本` | `review_conflict_keep_manual` | banner 确认保留人工版本；提案进入已拒绝/冲突状态，未改写 Vault 人工版本 |
| 重新评估并提交 | 冲突提案 → `重新评估` → 确认 → 新提案 `重新评估结果` 出现 → 批准 → `提交应用` | `review_reassess_and_commit` | 新提案状态依次 `待确认` → `已批准待应用` → `已应用`；Vault 写入新内容；截图 `review-applied-light-1280.png` |
| 批准并提交（正常路径，acceptance） | 资料提案 `资料部署结论` 与语义关系提案批准/提交 | acceptance `proposal_approved_and_committed` / `semantic_relation_committed` | 提案/关系真实写入 Vault/State，来源/差异/证据保持 |
| Attention 冲突 → 关闭 | `prop-attention.txt` 组织器输出 conflict → 生成待处理事项 `需要人工处理的资料冲突` → 切 `待处理事项` → 选中 → `关闭` | `review_attention_close` | 详情显示 `已解决`；列表计数同步，切回提案模式后其他提案仍可见 |
| 未知超时（Unknown） | 选中待确认新提案 `未知示例`；对唯一 shared desktop-bridge 发 `SIGSTOP`；点击 `批准`；等待 30s 动作超时 | `review_unknown_timeout_state` | banner：`操作“批准提案”的结果未知：未在限定时间内收到运行时答复。已刷新权威状态；请确认后手动重试，系统不会自动重放该操作。`；不伪造成功 |
| 断线 / 重连 / 不自动重放 | 对冻结 Bridge 发 `SIGKILL`；观察断线；等待新 Bridge 自动重连 | `runtime_disconnect_visible` / `bridge_reconnect_restored` / `review_unknown_not_auto_replayed` | 两窗口显示 `Runtime 未连接` + `Runtime 连接已断开…重新连接` banner；新 Bridge PID 与旧不同且仍唯一；重连后 `Runtime 已连接`，提案仍为 `待确认`，无自动重放；截图 `review-unknown-timeout-light-1280.png` |

## 唯一动作与状态一致性检查

| 检查点 | 结果 |
| --- | --- |
| 同一场景一个主操作 | 审核详情按状态渲染单一主操作 + 次操作（如 `批准`/`拒绝`，冲突时 `重新评估`/`保留人工版本`/`拒绝`），无重复按钮 |
| 技术字段折叠 | 原始 proposal/issue ID、哈希、来源内部字段收进 `技术信息` `<details>`；列表行不再出现字面 `null` |
| 筛选/列表/详情一致 | 成功决定后自动把筛选重置为 `全部`，避免已处理项从列表消失但详情仍停留造成“陈旧冲突”错觉；`select_review_row` helper 失败时会输出 rows/banner/filter/detail 便于定位 |
| 冲突/拒绝后无覆盖 | 外部人工修改在冲突提交后保持；`保留人工版本` 不改写 Vault；`重新评估` 生成新提案而非复用失效冲突 |
| Unknown 结果不伪装 | 超时只在 UI 显示 `结果未知`，刷新权威状态；Runtime 未被写入（Bridge 在请求未执行前被冻结/杀死）；手动重试才可产生新动作 |
| 状态更新可验证 | 所有状态断言读取 DOM 详情/列表文本，而非内部变量；截图来自真实 Electron |

## 说明

- 本轮使用的 Provider 是本地测试 SSE fixture；真实外部 Provider 的提案质量/召回证据继承 R5 Final 记录，不在本轮重复宣称。
- Attention 的 `重开`/`忽略`/`重新评估` 由后端既有 R3 测试与代码路径保留；本轮真实 Electron 覆盖了冲突生成、`关闭`（resolve）与列表刷新，其余 Issue 子动作未逐项自动化，在最终报告列为未验证子路径。