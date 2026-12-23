# 多 Agent 真实验收

## 真实 Provider 调用链

### P04（父 + 子）— PASS

- 父工具序列：`capability enable`（2 次探测/启用）→ `browser_tab navigate /page-a` → `snapshot` → `browser_act fill parentA` → `snapshot` → `spawn_agent` →（child 运行）→ `snapshot`（确认仍为 PAGE A）→ `browser_act click Save A` → `snapshot`。
- 子 Agent（Euclid，default role）任务：独立子会话中 `capability enable` → `browser_tab navigate /page-b` → `snapshot` → `browser_act fill childB` → `browser_act click Save B` → `snapshot`；其中 12 条 sub_agent_activity 全为 browser/capability 成功调用，`sub_agent_finished ok=true`。
- 服务端事实：`page-b=childB` 与 `page-a=parentA` 各 1 次保存；父页面未被 child 覆盖；主进程启动次数 2（父/子独立实例），峰值 23 个 Chrome 进程，结束后 0 残留。wall 45.289s（BCT 41.480s / closeout 3.809s）。
- Token：父 11 req / in 93,735 / cached 80,832 / out 695 / reason 97；子 progress 8 条累计 in 243,643 / cached 217,408 / out 5,987（不同记录口径分列，不混算）。

### P05（两个子 Agent 并发）— PASS

- 父在同一 assistant 消息发出两次 `spawn_agent`（配置允许并行工具调用；父共 4 次工具调用：两次 capability enable + 两次 spawn_agent），子任务分别操作 `/page-a`（childA）与 `/page-b`（childB）。
- 子活动交错证据：`sub_agent_activity` 共 20 条中两个 child id 的 `browser_tab`/`browser_act` 事件交替出现，并均为 `is_error=false`；两个子任务都 `ok=true`、`completed_with_findings`。
- 服务端事实：`page-a=childA`、`page-b=childB` 各 1 次，无覆盖、无丢失；2 个独立浏览器实例，峰值 24 个 Chrome 进程，结束后 0 残留。wall 30.642s（BCT 19.158s / closeout 11.484s）。
- Token：父 5 req / in 41,813 / cached 34,688 / out 1,169 / reason 430；子 progress 13 条累计 in 304,834 / cached 275,840 / out 4,161。

## 机械场景覆盖（R3-B 集成测试 + Provider）

| 任务 | 覆盖 |
| --- | --- |
| 任务一 父/子不同页面不覆盖 | `r3b_parent_child_and_sibling_scopes_do_not_share_pages` + P04 |
| 任务二 两子 Agent 同域名隔离 | `r3b_parent_child_...`/两 ephemeral 实例 + P05（不同页面与独立 Profile） |
| 任务三 延迟 Popup 归属 | `r3b0_popup_ownership_across_sessions`（A 不收养 B 延迟 popup；popup 关闭 opener 后保持归属；无 opener 页面保持 unowned）+ `concurrent_clicks_return_each_openers_popup`（并发点击各自 opener） |
| 任务四 取消一个子 Agent，另一个/父继续 | 取消只作用于调用/scope（side-effect 真实测试；Server P12；子 scope cleanup 只关闭自身） |
| 任务五 两任务同独占 Profile 一成一忙 | P10（CLI headed 持有 + Agent 收到 ProfileBusy，无数据损坏、无抢占、已有实例存活）；CLI+Desktop conflict 同理 |
| 任务六 不用 Browser 的子 Agent 不创建进程 | `r3b_unused_session_creates_no_profile_or_process` + 性能无 Browser Agent（0 启动） |

说明：P04/P05 为真实 Provider 任务，提示词包含任务编排要求（启动子 Agent 的具体目标），子 Agent 的工具选择由模型自主完成；机械隔离同时由确定性/真实浏览器集成测试覆盖，不混称模型自主性证明。
