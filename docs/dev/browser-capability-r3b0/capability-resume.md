# B0-01 — 同 Session 恢复 Capability 激活

## 根因

- 普通 Chat Session 的激活状态只存在 `Application.capability_activations`（进程内 `HashMap<session, SharedCapabilityActivation>`）；`leveler run --resume`、新 TUI/Desktop daemon、Server 重启创建新 `Application` 后为空。
- Goal 会话已有 `goal_capabilities` 持久恢复路径；Chat 没有对应持久事实。新进程首个请求 `capability_activation_for(scope)` 返回空 cell；Browser 不是 default_active，`CapabilityDisclosure.exposed(browser)=false`，模型看到 10 个工具（schema 2996）。
- 其他 Tool Pack（multi_agent/web/skills 等）走同一通用 cell，因此是通用 Capability Activation 机制缺陷，而不是 Browser 特例。

## 修复（通用 Owner，不新增第二状态机）

| 层 | 变更 |
| --- | --- |
| `leveler-storage` | 迁移 `0073_session_capabilities.sql`：`session_capabilities(session_id, capability_id, created_at)`，PK(session,capability)，FK `ON DELETE CASCADE`；`SessionRepository` + `SessionCapabilityStore` trait（`Database` 实现）读写；append-only / 幂等 |
| `leveler-agent` | `SharedCapabilityActivation` 绑定可选 `SessionCapabilityStore` + `SessionId`；`restore_session_activations()` 每进程 cell 加载一次，已知 CapabilityId 才恢复（跳过 `memory`/未知/退役）；`enable`/`enable_with_authority` 的 session 级激活先持久化成功再暴露，失败不激活 |
| `leveler-app` | `engine_for_session_with_query` 在构造 `CapabilityDisclosure` 前为 `Some(scope)` 绑定 store 并恢复；每轮仍按当前宿主事实重算 `available`/`permitted`，历史激活不是授权 |

恢复流程（每轮/首个请求前）：`capability_activation_for(scope)` → `attach_store` → `restore_session_activations` → disclosure 用当前 availability/permission 过滤 exposure → 工具注册/模型请求可见。**不自动启动浏览器**（浏览器仍懒启动，只有 navigate 才 `ensure_live`）。

## 语义边界

- 恢复的是“激活意图”；当前系统安装/候选/默认配置/权限/当前 Browser Session 存活/旧页面存在均在恢复时重新计算或不恢复。
- 旧 Session 无行 → 无激活（默认行为）；删除 Session 级联清理；回滚旧二进制忽略新表（旧二进制可能拒绝高版本迁移，按 RELEASE 策略停写备份/快照回滚）。
- 明确禁用的能力：当前产品协议无 capability disable action；未知/退役 id 恢复时跳过；权限收窄/浏览器不可用/候选失效时 `exposed=false` 且 catalog 给出 `available`/`permitted`/detail。
- Goal 激活仍走 `goal_capabilities`；`bind_goal` 行为不变，新 Goal 不继承旧 Goal，Session 自身激活不被 Goal 替换。
- 多个独立 Session 隔离（cell/store key 按 session id）；同一 Session 多次恢复幂等；工具注册失败/恢复读取失败：`restore_session_activations` 返回错误使该轮 engine 构造失败，不静默当作空激活；持久化失败：enable 返回错误且不暴露。

## Red → Green

- Red（基线 `96e340fe`，`evidence/red-app-resume.txt`）：新进程恢复首请求工具列表缺少全部 Browser/可选包（测试用 multi_agent 通用路径证据：`spawn_agent` 不在列表）。
- Green：`capability_turn_scope` 6/6 通过（新增正常重启恢复、从未启用不恢复，更新被杀进程样本期望为“持久激活仍恢复”）；`leveler-agent` 4 项持久化单元测试；`leveler-storage` 167+ 测试含迁移。

## 真实验收（真实 Provider）

`evidence/p02.json` / `evidence/provider-summary.json`：3 组独立 Session（run1 新 CLI 进程启用 Browser 填表未提交 → 进程退出 → `leveler run --resume <同一 Session>` 新进程未提前 enable 发送新任务）：

| 组 | Session ID | 恢复前首请求工具（摘要） | 首请求 active | 首请求 Browser 工具 | 重新 enable | 真实结果 |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | `3d3958bf-240f-409b-900c-8aa5de94c38c` | 13 tools / schema 3900 | `[Browser]` | tab/act/inspect 全部存在 | 否 | 填表+提交，服务端 POST name=ada0 一次，页面 `SAVED name=ada0` |
| 1 | `fd5bdf12-915f-4949-872e-eff6b59f5a36` | 同上 | `[Browser]` | 全部存在 | 否 | 同上 ada1 一次提交 |
| 2 | `1daffbc9-c7fe-43b4-8507-ebf056fe5a14` | 同上 | `[Browser]` | 全部存在 | 是（模型自行调用；首请求已暴露工具） | 同上 ada2 一次提交 |

- 3 组均无 False Completion；3/3 首请求 schema 3900 - 默认 2996 = 904 tokens（三 Browser 工具）且 active=`[Browser]`。恢复机制不依赖 enable；2/3 模型未调用 `capability enable`，g2 模型首步按旧 Tab 操作得到 “no browser has been started in this session” 后自行调用 `capability enable browser`，随后正常 navigate 并完成提交（模型自选行为，不是框架/客户端在恢复前 enable，也不影响首请求已包含三工具的事实）。
- 模型个别首步先对旧 Tab 调 `snapshot`/`browser_act` 得到 “no browser has been started in this session”，随后正常 `navigate` 完成（见 `provider-summary.json` 中 P02 resume turn errors=1）；说明恢复只激活工具，不自动启动浏览器，且无状态错报。
- 同 Session 不同进程历史页面/Ref 不恢复：run2 重新 navigate 新页面完成新任务；不伪造旧 Tab/旧连接。
- `evidence/p05.json` 还证明跨进程同一 Profile 数据（Cookie/LS/IDB）保留；`P07` 证明 active Browser Live 与 Profile 锁冲突路径。
