# R5 Legacy Memory ↔ MindSpace 受控切换

## 1. 路由权威与状态

- 唯一持久规则沿用既有 `[mindspace].enabled`（全局 `config.toml`）与 `[memory].rollout`；路由枚举沿用 `KnowledgeBackend::{Disabled, LegacyMemory, MindSpace}`（wire 名 `disabled`/`legacy_memory`/`mindspace`）：
  - `enabled=true` 且 Space/state/index 可用 → `mindspace`；
  - `enabled=true` 但目标不可用 → `disabled`（Fail Closed，不回退 Legacy）；
  - `enabled=false` 且 `[memory].rollout != off` → `legacy_memory`；
  - `enabled=false` 且 `rollout=off` → `disabled`。
- 同一 Workspace/Session 任一时刻仅一个权威后端；Runtime 既有路由在 MindSpace 模式下绝不写 Legacy `~/.leveler/memory`，也不回填 Legacy 内容；Legacy 模式也不写 MindSpace。
- **默认值不变**：未初始化/未选择 MindSpace 的安装仍走原配置；R5 只提供显式 CLI 切换/回滚能力，不隐式更改用户默认。

## 2. Cutover 流程（`leveler mindspace cutover ...`）

- `cutover preflight [--rollback]`：只读检查（不改文件、不创建 Vault/state）。
  - 校验全局 config 可解析且通过 `GlobalConfig::from_toml_str`；
  - 解析 `[mindspace].vault_path/state_path`（相对路径按 Leveler home 解析，拒绝 `..`/绝对越界）、`space_id` 或 workspace binding/唯一 Space；
  - 检查 state 存在、可打开且 schema 兼容、Space 可打开、`index.sqlite` 存在且索引状态为 `ready`；
  - 检查持久中断/并发：active scope leases（`scope_locks`）、未完成 commit intents（prepared/exchanged/critical）、pending tombstones、pending adoptions、in-flight visual analyses、未完成 asset imports、pending proposals/observations（后两者报告但不阻断）；
  - 检查 Legacy Memory 目录存在性与 `[memory].rollout`，披露两后端数据保留、不迁移、不互相同步；
  - 目标不就绪、存在活跃任务/未完成意图、索引未 ready 等 → `ok=false` 并退出非 0。
- `cutover apply`：再次执行 preflight（非 ok 拒绝）；原子写入 `[mindspace].enabled = true`（`provider_config::update_at`：文件锁 + TOML 验证 + 原子替换，保留注释与无关表）；持久化不含正文的 cutover journal 到 `<state>/cutover/`；返回 `applied`，重复调用幂等返回 `already_applied` 且不改写文件。
- 幂等与身份：切换不移动/删除 Legacy 文件，也不改 MindSpace 数据；Legacy 后台代码保留供回滚使用。

## 3. Rollback 流程

- `cutover rollback`：preflight 同方向校验；若 MindSpace state 可读且存在 active lease/未完成 commit intent 则阻断，避免与在途写入竞争；若 state 不可用/损坏仍允许回滚（仅反转配置），明确警告不删除 MindSpace 数据。
- apply 原子写入 `[mindspace].enabled = false`，保留 MindSpace Vault/state/backups，Legacy 原有数据原样恢复为其配置下的活动后端；`already_legacy` 幂等。
- **数据语义**：回滚不把 MindSpace 期间产生的知识合并进 Legacy Memory，也不把 Legacy 内容迁回 MindSpace；界面/CLI 警告明确披露两后端不自动同步。

## 4. 双写与重复注入负控

- 既有 `backend_switch_never_dual_writes_or_backfills_the_other_backend` 覆盖：Legacy 轮次只写 Legacy；切换后 MindSpace 轮次只写 MindSpace；再切回 Legacy 轮次只写 Legacy，且 MindSpace 观测/内容不被回填；Legacy 笔记不进入 MindSpace。
- 新增 `mindspace_cutover` 单元测试与 `mindspace_r5_commands` 端到端测试覆盖：preflight 阻断（索引未 ready、活动 lease、准备中 commit intent、损坏 config）、原子切换保留注释/其他表、幂等 apply/rollback、journal、回滚保留两后端数据与 Legacy 文件、恢复 capability 不触碰默认配置。
- 结果：不产生双写、无重复 Recall、无静默回退；未完成 Worker 由 preflight 阻断而非在切换中继续写错目标。
