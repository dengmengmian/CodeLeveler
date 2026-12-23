# Legacy / Coding Agent / R3 / R4 / R4.1 回归

| 范围 | 命令/证据 | 结果 |
| --- | --- | --- |
| Legacy Memory 产品路径 | `leveler-app/tests/memory_integration.rs` 28 tests；CLI `memory_commands.rs` 4 tests；`clear` 路径 | PASS |
| Legacy Memory 关闭/不污染 | `memory_disabled_integration` / `mindspace_switch`（不写 legacy） | PASS |
| 路由切换 | `mindspace_switch`（Legacy→MindSpace→Legacy，无双写/无回填） | PASS（22.16s） |
| MindSpace R1/R2/R3/R4/R4.1 核心 | `leveler-mindspace` 全量（包含 `r3_direct_and_attention` 6、`r4_assets` 17、`r41_visual` 5、`proposal_commit` 9、`search_and_index` 4、`vault_consistency` 12、`forget_safety`、`obsidian_compat`、`layout_compatibility`、`performance` 等 + R5 新测试 12） | PASS（见 `evidence/mindspace-all-tests.log`） |
| App MindSpace/Memory 集成 | `mindspace_integration` 16、`mindspace_assets` 4、`mindspace_disabled` 1、`mindspace_fail_closed` 1、`mindspace_switch` 1、`mindspace_watcher` 1、`memory_integration` 28 | PASS（`evidence/app-regression.log`） |
| CLI MindSpace/Legacy | `mindspace_commands` 6、`mindspace_assets_commands` 2、`mindspace_r5_commands` 4、`mindspace_visual_commands` 2、`memory_commands` 4 | PASS（`evidence/cli-regression.log`） |
| Coding Agent Runtime 共享路径 | 本 R5 未修改 `runtime/`、`domains/coding/` 与 Coding Agent loop；仅新增 `runtime/leveler-runtime-storage` 只读聚合方法与 CLI 只读 usage；既有 `leveler-agent` 测试沿用 R4.1 回归结论，本轮针对性跑通 App/CLI 集成 | PASS（范围说明） |
| R4.1 真实视觉 provider | 本轮重跑 `mindspace_visual_real_provider`（见 real-provider-acceptance） | 见报告 |
| 架构门禁 | `./dev arch` / workspace check / clippy 受影响 crate（见报告最终日志） | 见报告 |
