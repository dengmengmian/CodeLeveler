# R3-B0 实现范围与契约

## 提交逻辑（详见 integration.md 最终 hash）

1. `Fix browser shutdown, window.open, popup ownership and snapshot generations`：`leveler-browser`（B0-02/03/04/05/07）+ 共享 capability fact 类型/方法 + 真实浏览器测试。
2. `Persist session capability activations and reuse the browser capability fact`：`leveler-storage` migration/API、`leveler-agent` activation cell、`leveler-app` 恢复与共享 API、`leveler-server` 投影、相关文档与测试。
3. `Add R3-B0 real-browser performance probe and blocked-popup coverage`：测试补充（无生产逻辑变化）。
4. `Commit snapshot DOM markers only after generation validation`：B0-05 两阶段 prepare/commit 收尾，确保超时/取消/失败 prepare 不写旧 DOM 标记（`snapshot.js`、`backend.rs`、`cdp.rs`、`webdriver.rs`、`session.rs` 及测试）。
5. `Add R3-B0 reliability continuity implementation reports and evidence`：首版文档与脱敏证据；最终文档刷新见 integration.md。

## 修改文件

| 文件 | 变更 |
| --- | --- |
| `capabilities/leveler-browser/Cargo.toml`, `Cargo.lock` | 添加即用 `fs2`（已在 workspace）用于 Profile flock |
| `capabilities/leveler-browser/src/error.rs` | `ProfileBusy` 结构化错误 |
| `capabilities/leveler-browser/src/backend.rs` | `RawTab.opener` |
| `capabilities/leveler-browser/src/cdp.rs` | ProfileLock；baseline 端口检测；ProcessSingleton→ProfileBusy；优雅关闭；移除 browser-level autoAttach；explicit attach + focus emulation；openerId/closed-target；list/close 归属信息；测试 |
| `capabilities/leveler-browser/src/session.rs` | TabState owner Option、opener reconcile、unowned；TabLease 每 Tab 串行；snapshot 成功提交；generation epoch；capability_fact；测试 |
| `capabilities/leveler-browser/src/js/snapshot.js` | prepare 阶段仅计算并写 pending，不触碰 DOM 属性；commit 脚本验证 generation/元素连接后原子写/清 `data-leveler-ref` |
| `capabilities/leveler-browser/src/types.rs`, `lib.rs` | `BrowserCapabilityFact`/Candidate 类型导出 |
| `capabilities/leveler-browser/src/webdriver.rs` | `RawTab.opener: None`（WebDriver 无 opener 事件，不猜测） |
| `domains/coding/leveler-storage/migrations/0073_session_capabilities.sql` | Session 级能力激活表（FK 级联） |
| `domains/coding/leveler-storage/src/session_repo.rs`, `session_store.rs`, `lib.rs` | Repository 方法 + `SessionCapabilityStore` trait/impl |
| `domains/coding/leveler-agent/src/capability.rs` | 激活 cell 绑定 store、恢复/持久化、失败不激活；更新/新增测试 |
| `products/codeleveler/leveler-app/src/lib.rs` | `browser_capability_fact`；每轮恢复激活；工具组合共享 fact |
| `products/codeleveler/leveler-server/src/http/mod.rs` | `/v1/capabilities` 使用共享 fact + 脱敏投影 + 单测 |
| `docs/SERVER_MODE.md`, `docs/SERVER_MODE.zh-CN.md` | 公开能力字段文档同步 |
| 测试 | `capabilities/leveler-browser/tests/r3b0_real_browser.rs`；`capability_turn_scope.rs`；storage/agent/browser/server 单测 |

## 架构 Owner / 边界

- Runtime 仍是执行生命周期/状态权威；本改动不新增 Runtime/Capability Browser Session 权威/Tool Host/权限系统/Agent Loop/Registry/后台服务。
- Browser Session/Tab/Ref 仍在 `leveler-browser`（能力层）；Host 组合通过 `Application` 提供共享 fact；Session 激活持久化在既有 `sessions.db`（Coding/storage 权威），Goal 仍用 `goal_capabilities`。
- 不新增 crate；`fs2` 为已有 workspace 依赖（安全/供应链见后续说明，无新增外部网络/未锁定版本）。
- 不更改三工具 schema/动作/必填参数；不改变 Full/Auto/Restricted 权限契约；CUA/ego/MCP/MuxLayer 未改。

## 数据迁移与兼容/回滚

- 迁移 0073 只新增 `session_capabilities`，不改写既有表；旧 Session 无行=无恢复激活（老行为）。
- 回滚：停写、备份 `sessions.db`+WAL；使用旧二进制读取高版本迁移可能被 sqlx 拒绝，需恢复备份；新表数据可丢弃（不涉及 Profile/用户浏览器数据）。
- 失败语义：恢复读取失败让本轮 engine 构造报错而非静默空；enable 持久失败返回 "capability persistence failed" 且不暴露；旧 Session/退役 id 跳过。
- 不删除/迁移/修改浏览器 Profile 数据；不清理 Chrome lock。

## 清理

无临时 probe/调试输出/孤儿代码留在生产文件；测试探针为 `#[ignore]` 显式 opt-in。临时实验脚本/Profile/运行目录在 `/tmp/r3b0-exp`，最终清理（见 integration.md）。
