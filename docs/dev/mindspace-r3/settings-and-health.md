# Settings, Health & Layout Migration

## 1. 设置展示（只读现状 + 显式策略开关）

Desktop 设置页展示并来自宿主 `UiMindSpaceStatus`：

- 当前后端与 reason、Space 名/ID/kind、Vault/State 路径、Vault 布局（english/legacy）、系统目录列表、输出语言（仅约束自动生成文件名/正文，系统目录固定英文）。
- Capture 自动捕获、Dream 自动整理、Dream 最小待处理、空闲触发秒数、Recall 限制/字节上限。
- 完整访问 Shell 边界说明：保持既有 FullAccess Shell 行为，不新增 Vault Shell 写隔离，残余风险由受管文件工具与 Commit Authority 承担。
- 低风险自动提交策略当前状态/开关（需确认）、自动应用历史（applied/conflicted/failed 与时间/目标/错误摘要）。

## 2. 健康与 Watcher/Index

- 状态包含 `Watcher` 运行/对账/全量扫描/自身写入忽略/最近错误/耗时；`Index` 状态/dirty/indexed_nodes/detail；Capture/Dream 活动、最近捕获范围、导入观察数、最近计划决策与最后错误。
- `QueryMindSpaceHealth` 返回宿主生成的体检报告：Vault/state/index 检查、缺失文件、悬挂关系、parse errors、索引健康、未完成 intent、冲突记录、待处理提案/事项等，限制发现数并标注 truncated；Desktop「运行体检」按钮触发只读体检展示。
- 检查路径不修改 Vault/state。

## 3. 布局迁移

- `PreviewMindSpaceLayoutMigration` 返回当前/目标布局、计划重命名项、冲突、待处理提案数、`safe_to_apply`。`plan_hash` 绑定计划内容。
- Desktop 设置页「预检布局迁移」后展示计划/冲突/safe 状态与哈希；仅当 `safe_to_apply` 时可点击「应用布局迁移」，需确认并传 `expected_plan_hash`；宿主再次校验哈希/gates 后执行 `migrate_layout(false/true)`，失败返回真实错误。冲突/待处理提案阻止应用。
- CLI `mindspace migrate-layout` 提供相同预检/应用能力；R2 既有迁移测试通过。

## 4. 验证

- Desktop fixture：设置页显示 Watcher/健康/计划哈希/策略默认关闭；显式确认开启→状态显示已开启→确认关闭→恢复关闭；布局预检安全时执行应用成功。证据 `evidence/fixture-desktop/r3-fixture-evidence.json`（`settings_health_layout: {health_plan: true, layout_apply: true}`）。
- 真实 Desktop：设置页显示真实 Watcher/健康、低风险自动提交关闭、布局计划信息；`evidence/desktop-real/r3-real-evidence.json`。
- CLI：`migrate_layout_dry_run_apply_preserves_identity_and_blocks_unsafe_conflicts` 通过。
- 布局迁移策略/语言/索引等 R2 单元与集成测试随 `cargo test -p leveler-mindspace` 回归通过。
