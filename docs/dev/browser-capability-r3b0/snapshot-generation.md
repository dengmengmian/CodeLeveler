# B0-05 — Snapshot 与 Generation 一致性

## 根因

`Browser::snapshot` 在调用 backend 前 `bump(tab)`；失败时旧 generation 失效。`snapshot.js` 先 `removeAttribute` 清空全部旧 ref 再遍历；中途异常（页面脚本令 `getBoundingClientRect` 抛错）会破坏旧 DOM 标记。无每 Tab 串行，两个并发 snapshot 可交错。Browser 重启后 TabId（`tab-1`）和 generation 从 0 重新开始，旧 ref 字符串可能在同号新页面上碰巧成立。

## 修复

| 位置 | 语义 |
| --- | --- |
| `session.rs` `TabLease` | 每 Tab `Arc<tokio::sync::Mutex<()>>` 串行化 navigate/reload/act/snapshot/close_tab/screenshot/inspect/select_tab；不同 Tab 独立；不持有全局 live 锁等待协议 |
| `snapshot` | 在 lease 下读 base generation，以 `base+1` 请求后端（仅用于 DOM 标记）；成功后校验同 backend Arc（实例未替换）、同 session/tab 仍存在、generation 仍为 base，才原子提交 `generation=next`；任何失败返回错误且**不提交** |
| `act`/`navigate`/`reload` | 在 lease 下执行成功后提交 bump（URL 导航成功/act URL 变化）；失败不 bump |
| `snapshot.js` + backend | 两阶段提交：prepare 阶段只计算行与 `pending=[el, ref]` 并存入 `window.__levelerSnapshotPending`，不触碰 DOM；Browser 校验实例/Tab/generation 后调用 `commit_snapshot`；commit 脚本确认 pending generation 匹配且所有元素仍 connected 才清除旧 `data-leveler-ref` 并写入新属性；失败/超时/取消的 prepare 不破坏旧 DOM 标记 |
| `Browser.next_epoch` | 每次创建新 `Live` 分配 epoch；新 Tab 初始 generation = `epoch * 1_000_000`；ref 仍 `<generation>e<n>` 格式不变，重启后旧 ref generation 不可能等于新页初始/后续低代 |
| commit 校验 | 同 backend/实例、同 Tab 归属（own 校验）、同 generation；关闭/替换/断线返回 `TabClosed`/`Disconnected`/`RefStale`，不发布半状态 |

## 10 项不变量与验证

| # | 不变量 | 验证 |
| --- | --- | --- |
| 1 | 同页两个并发 Snapshot 不覆盖错误结果 | unit `concurrent_snapshots_on_one_tab_are_serialized`（gen 1/2 唯一）；真实 `r3b0_snapshot_failure_concurrency_and_navigation` 并发 spawn gen 相邻唯一 |
| 2 | 迟到结果不覆盖更新事实 | 租约串行 + prepare/commit 两阶段 + commit 校验 generation/backend/isConnected；cancelled future drop 由 `PendingCall` 清理 pending，迟到 prepare 只留 pending 不写 DOM；真实导航并发测试 |
| 3 | 导航后旧 Ref 失效 | unit `navigation_invalidates_refs...`；真实慢快照期间导航后旧 ref `RefStale`；既有 acceptance b3 |
| 4 | 重启后旧 Ref 不重新生效 | unit `restarted_browser_instance_cannot_revive_old_refs`（epoch stride）；真实重启后旧 ref `RefStale` 且 generation 进入新 epoch |
| 5 | 页面关闭后旧 Ref 不可用 | unit/真实 close_tab 后 `TabClosed`；reconcile 移除 State/locks |
| 6 | 不同 Tab generation 不串用 | `TabState` per-tab；lease per-tab；unit 并发测试 |
| 7 | 不同 Browser Session Ref 不错误绑定 | `own_tab` 校验；真实跨 Session ref/tab 拒绝（含 unowned） |
| 8 | 断线后旧 Ref 不解释 | `backend()`/`acquire_tab` 检查 disconnected；unit `disconnected_browser_rejects_old_refs...` |
| 补 | 超时/取消/commit 失败不破坏旧 Snapshot | prepare 不写 DOM；`validate_commit_state` + `commit_snapshot` 失败不 bump；unit `failed_snapshot_commit_keeps_generation_and_old_ref_valid`；真实 throw 失败保留旧 ref |
| 9 | Snapshot 失败期间页面真实变化不保留失效 Ref | 导航走同一 tab lease 并 bump；DOM 节点被移除时既有 `object_for` 查询失败（`data-leveler-ref` 缺失→`RefStale`）；失败脚本不破坏 DOM 标记 |
| 10 | Generation 一致仍保留 DOM 身份校验 | `object_for` 始终按 `[data-leveler-ref="<token>"]` 查询，不重定位、不重试 `/` 查找 |

## Red → Green

- Red（基线）：`red_failed_snapshot_keeps_old_ref_valid` 失败：旧 ref `2e2 is from snapshot generation 2; this tab is on 3`（`evidence/red-browser.txt`）。
- Green：真实 `/patch` 页：首次 snapshot gen2 → Patch 后 snapshot 失败 → 旧 ref 点击 OK 成功并恢复原型 → 新 snapshot gen3（=2+1）→ 旧 ref `RefStale`。真实浏览器完整套件通过；既有 acceptance 通过。
- Snapshot 超时/取消/断线：Timeout/Cancelled/Disconnected 返回错误且不提交（unit + 既有取消/断线 acceptance）；页面关闭走 `TabClosed`。
- 不以关闭 stale 检查换取便利；未改变模型可见 ref 格式/工具协议。
