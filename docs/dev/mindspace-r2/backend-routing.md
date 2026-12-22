# Knowledge Backend Routing

## 1. 配置与默认值

`[mindspace]`（全部可选；默认关闭）：

| 字段 | 默认 | 含义 |
| --- | --- | --- |
| `enabled` | `false` | 启用 MindSpace 单后端；默认保持 legacy memory |
| `vault_path` / `state_path` | 启用时必填（可为 home 内相对路径） | 必须指向已显式 `leveler mindspace init` 初始化的 Space；相对路径禁止 `..`/根组件 |
| `space_id` | 无 | 首次绑定时显式指定；workspace 已绑定后若配置不一致 fail closed |
| `auto_capture` | `true` | turn settle 自动 Capture |
| `auto_dream` | `true` | 自动 Dream |
| `dream_min_pending` | `20` | 自动 Dream pending 阈值 |
| `idle_secs` | `180` | 空闲触发 Dream 秒数（约 3 分钟） |
| `recall_limit` / `recall_max_bytes` | `6` / `6144` | Prompt recall 上限 |

`[memory]` 配置、数据与 CLI 未迁移；`[mindspace].enabled=false` 时完全不创建 MindSpace Vault/state，也不改变 legacy 行为（`mindspace_disabled` 测试）。

## 2. 单后端路由

`MindSpaceRuntime::route(session_scope)` 每次按当前配置代次解析：

| 条件 | backend | Prompt 注入 | Capture |
| --- | --- | --- | --- |
| `[mindspace].enabled=false` 且 legacy rollout != off | `legacy_memory` | 原 legacy access/index | 原 legacy Capture/Dream |
| `[mindspace].enabled=false` 且 legacy rollout = off | `disabled` | 无 | 无 |
| `enabled=true` 且状态已初始化、workspace 绑定成功/Space 显式存在 | `mindspace` | 仅 MindSpace recall brief + Vault access policy | 仅 MindSpace Capture worker |
| `enabled=true` 但未初始化/路径无效/无绑定/绑定冲突 | `disabled`（`reason` 明确） | 无 | 无，且不 fallback legacy |

workspace key 为 `codeleveler:<memory workspace dir name>`；首次在显式 `space_id` 下成功解析后写入 `space_workspaces`，后续解析校验绑定一致。相对路径以 `Layout.home().root()` 为基准，确保隔离测试 HOME 不触及真实用户目录。

## 3. 不双写/不回填/可回滚

- MindSpace 激活时 `memory_after_turn` 不进入 legacy Capture 准入/队列；`compose_tool_surface` 不附加 legacy access resource/index；`recover_memory_captures` 只调用 MindSpace recovery。
- legacy 归零：同一 Session 的 MindSpace turn 不被 legacy `enqueue_missing` 回溯（disposition 缺失不会成为 eligible）；首次 MindSpace cursor 跳过历史只捕获当前 turn。
- 反向切换：MindSpace turn 不被 legacy backfill；切回 legacy 后新 turn 走 legacy 且不会进入 MindSpace（测试 `mindspace_switch` 三 turn 验证：legacy 1 条、MindSpace 1 条、legacy 新增 1 条且无交叉）。
- 失败关闭优先于静默回退；`KnowledgeRoute.reason` 可通过 `Application::knowledge_route_detail()` 查看，便于 UI/诊断提示去初始化或修复绑定。
- 停止/退出：`Application::drop`/`InteractiveRuntime::shutdown` 取消并等待 MindSpace capture/dream/scheduler worker；租约持久、崩溃后由下一次 claim/reconcile 过期回收。

## 4. 验证与证据

- `cargo test -p leveler-app --test mindspace_disabled`：默认关闭仍走 legacy，legacy 捕获生成 `memory/workspaces/.../memory_state.sqlite`，无 `mindspace/`。
- `cargo test -p leveler-app --test mindspace_fail_closed`：启用但未 init/绑定 → `backend=disabled`，无 legacy Capture 请求、无 Vault/state/memory 创建。
- `cargo test -p leveler-app --test mindspace_switch`：legacy→mindspace→legacy 热重载，无双写/回填。
- `mindspace_integration` 闭环：MindSpace 路径下 `root/memory` 不存在，MindSpace prompt 无 legacy “Cross-session memory”。
