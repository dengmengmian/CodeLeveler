# Final 2 · Attention 与 Review 完整验收

## 结论

`ATTENTION_FULL_FLOW = PASS`、`REVIEW_FULL_FLOW = PASS`。

新增真实 Electron 脚本 `scripts/mindspace-attention-complete.mjs`，在隔离 HOME/Vault/workspace + 本地测试 SSE Provider 下用真实 Runtime/Bridge 验证 Attention 重开、忽略、重新评估、状态恢复、幂等与 stale 冲突、CAS 不覆盖、Unknown 不重放、断线权威重查；20/20 检查 PASS，0 renderer error。与既有 UX closure（42 checks）和 acceptance（104 checks）共同覆盖 Review 全部状态。

## 场景与证据（20 checks）

| 检查 | 结果 | 权威验证 |
| --- | --- | --- |
| `attention_conflict_created_from_real_source` | PASS | 导入 `attn-conflict.txt` 生成 conflict issue，CLI `issues list` 确认 `open`、1 observation、1 source、revision 1 |
| `attention_conflict_detail_shows_evidence_and_sources` | PASS | Review→待处理详情显示原因、涉及笔记「产品架构」、证据 statement 与「打开原件」；issue ID 仅在折叠技术信息中（默认关闭） |
| `attention_defer` | PASS | UI 暂缓 → 详情/CLI 均 `deferred`，revision 1→2 |
| `attention_defer_persists_reload` | PASS | 独立窗口 `page.reload()` 后 Runtime 重连，已暂缓筛选仍显示该事项，CLI 仍 deferred |
| `attention_reopen` | PASS | 重新打开 → `open`，revision 2→3 |
| `attention_ignore` | PASS | 忽略 → 详情/CLI `ignored`，revision 3→4，列表行同步「已忽略」 |
| `attention_ignore_list_detail_synced` | PASS | 「待处理」筛选 0 行；「已忽略」列表有行且详情一致 |
| `attention_duplicate_idempotent` | PASS | 以当前 revision 再发一次 typed `decide_mind_space_issue(ignore)` → `ok=true` 幂等、revision 不变 |
| `attention_duplicate_stale_conflict` | PASS | 以旧 revision 发 typed `defer` → `ok=false, status=failed`（Conflict），权威状态/修订保持 ignored/revision 4，不覆盖 |
| `attention_reassess_creates_pending_proposal` | PASS | 重新打开后执行「重新评估」→ 详情出现「重新评估产生的提案」；CLI 新提案 `create_node` 状态 `pending` |
| `attention_reassess_does_not_bypass_proposal` | PASS | 新提案详情有「批准/拒绝/暂缓」、无「提交应用」；提交前 Vault 中无该提案 token 内容 |
| `attention_proposal_approve_commit_applied` | PASS | 批准 → 已批准待应用 → 提交应用 → 已应用；Vault 文件出现 `ATTENTION_REASSESS_TOKEN` |
| `attention_cas_conflict_not_overwritten` | PASS | 批准更新提案后外部编辑笔记 → 提交应用进入冲突；文件保留人工内容、未写入模型建议；按钮含「保留人工版本」「重新评估」 |
| `attention_conflict_keep_manual` | PASS | 保留人工版本 → banner「已保留当前人工版本」，文件仍为人工内容 |
| `attention_reject_state` | PASS | 新提案拒绝 → 详情「已拒绝」；CLI `proposals list --status rejected` 含该提案 |
| `attention_unknown_timeout_state` | PASS | 冻结 Bridge 后批准 → 30s 超时 banner「结果未知…不会自动重放」 |
| `attention_unknown_not_auto_replayed` | PASS | SIGKILL Bridge → Chrome「Runtime 未连接」→ 自动重连新 PID；详情仍「待确认」，CLI 提案仍 `pending` |
| `attention_authoritative_state_after_reconnect` | PASS | 重连后重新查询 Attention：UI 行与 CLI 权威状态一致（open 1 行） |
| `attention_review_six_states_reverified` | PASS | Approve / Reject / Commit→Applied / Deferred / Conflicted(Unknown) / Unknown 全部经真实 Runtime 事件确认 |
| `no_renderer_errors` | PASS | 0 pageerror / console error |

## UI 精简不回退

- 审批主操作只在审核详情内（一次出现「批准」）；无顶部「刷新」按钮。
- 技术字段/原始 ID/hash 收纳在「技术信息」折叠区，默认关闭。
- 审核操作期间不打断正在编辑的笔记（编辑流程由 acceptance `concurrent_chat_task_completed` / draft 测试覆盖）；状态成功后列表与详情同步。
- 失败/冲突/超时主文案中文化，技术原文折叠展示（见 `runtime-error-localization.md`）。

## 截图（`evidence/final-integration/attention/`）

- `attention-conflict-detail-light-1280.png`
- `attention-deferred-light-1280.png`
- `attention-ignored-light-1280.png`
- `attention-reassessed-proposal-light-1280.png`
- `attention-conflict-proposal-light-1280.png`
- `attention-unknown-timeout-light-1280.png`

## 复跑

```sh
LEVELER_BINARY=<abs>/target/debug/leveler \
node products/codeleveler/desktop/scripts/mindspace-attention-complete.mjs
```

证据：`evidence/final-integration/attention/attention-evidence.json`、`evidence/final-integration/attention.log`。

## 局限

- 真实外部 Provider 未调用；组织者计划由本地测试 SSE Provider 提供，状态与写入全部经真实 Runtime。
- 多客户端并发冲突（两个窗口同时改同一 issue）未自动化；已覆盖 stale revision 显式冲突与幂等。