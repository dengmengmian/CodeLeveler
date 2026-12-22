# Legacy Memory & Regression Evidence

所有测试在临时 HOME/Vault/state 下运行，未读取或修改真实用户 `~/.leveler/memory`、
真实 MindSpace Vault 或真实 Obsidian 配置。

| 范围 | 命令 | 结果 | 日志 |
| --- | --- | --- | --- |
| MindSpace crate | `cargo test -p leveler-mindspace` | PASS：48 unit + 6 forget_safety + 5 layout_compatibility + 1 obsidian_compat + 1 performance + 9 proposal_commit + 4 search_and_index + 12 vault_consistency (86 tests total; R2 73 继承 + 新增) | `evidence/final-mindspace.log` |
| Legacy memory crate | `cargo test -p leveler-memory` | PASS 250 lib + 1 namespace | `evidence/final-memory.log` |
| App MindSpace unit | `cargo test -p leveler-app --lib mindspace` | PASS 19 passed, 2 ignored（真实 Provider 评估 ignored） | `evidence/final-app-lib-mindspace.log` |
| Deterministic corpus/gates | `cargo test -p leveler-app --lib mindspace::organizer_eval::deterministic_corpus_gate_evaluation -- --nocapture` | PASS 124 样本 | `evidence/deterministic-corpus-eval.log` |
| App MindSpace integration | `cargo test -p leveler-app --test mindspace_integration --test mindspace_scheduler --test mindspace_disabled --test mindspace_fail_closed --test mindspace_switch --test mindspace_watcher --test mindspace_language` | PASS：1 disabled + 1 fail_closed + 11 integration + 1 language + 2 scheduler + 1 switch + 1 watcher = 18 tests | `evidence/final-app-mindspace.log` |
| CLI MindSpace | `cargo test -p leveler-cli --test mindspace_commands` | PASS 5（含 migrate-layout dry-run/apply/冲突阻断） | `evidence/final-cli-mindspace.log` |
| Legacy app memory integration | `cargo test -p leveler-app --test memory_integration --test memory_disabled_integration --test manual_review` | PASS 28 memory_integration + 3 memory_disabled_integration + 50 manual_review（含 memory 2） | `evidence/final-legacy-app.log` |
| Legacy app lib memory | `cargo test -p leveler-app --lib memory` | PASS 24 | `evidence/final-legacy-app-lib-memory.log` |
| Legacy TUI memory | `cargo test -p leveler-tui --lib memory` | PASS 38 | `evidence/final-legacy-tui-memory.log` |
| Legacy CLI memory | `cargo test -p leveler-cli --test memory_commands` | PASS 4 | `evidence/final-legacy-cli-memory.log` |
| Desktop memory action | `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | PASS 6/6 | `evidence/final-desktop-memory.log` |
| Clippy（mindspace/app/cli all-targets） | `cargo clippy -p leveler-mindspace -p leveler-app -p leveler-cli --all-targets -- -D warnings` | PASS | `evidence/final-clippy.log` |
| 架构门禁 | `./dev arch` | PASS 50 packages / 64 rules / 0 ratchet / 0 ratcheted exceptions | `evidence/final-arch.log` |

## 兼容性说明

- `ConsolidationStore`/`CaptureStore`/ProposalStore/Commit Authority/Revision/FTS 语义未改变；
  R2 默认 `[mindspace].enabled=false`、单后端路由、fail-closed、switch 不双写、forget
  suppression、人工编辑冲突、秘密投影均保持。
- `StoredPlan` 新字段全部 `serde(default)`；R2 持久计划（schema_version=1，旧中文路径）
  可直接反序列化并恢复（`dream::tests::legacy_r2_persisted_plan_deserializes_without_new_fields`、
  `restart_recovery_resumes_persisted_external_plan_without_model_call`）。
- R1 测试中手工使用中文路径的 Vault 兼容测试保持通过（自定义/旧布局路径仍可读写）；
  新建 Vault/Organizer 默认输出英文系统目录。
- 新增依赖 notify / 直接声明 unicode-normalization；Cargo.lock 更新；未引入图/向量库。
- 已发现但未修改的基线差异：`cargo fmt --all -- --check` 在未修改文件
  `capabilities/leveler-memory/src/{query_expansion.rs,schema.rs}` 报告既有格式差异
  （R2 基线已存在，不在本轮范围；本轮变更文件已按 rustfmt 格式化）。

## 最终 main 复验（d0d84986 / tree fed4c705）

最新 main（含并发合并的 origin/main browser 变更）重跑：
- `final-main-mindspace.log`、`final-main-memory.log`、`final-main-app-lib-mindspace.log`、
  `final-main-app-mindspace.log`、`final-main-cli-mindspace.log`、
  `final-main-deterministic-corpus-eval.log` 全 PASS；
- `final-main-legacy-app.log`（28+3+50）、`final-main-legacy-app-lib-memory.log`（24）、
  `final-main-legacy-tui-memory.log`（38）、`final-main-legacy-cli-memory.log`（4）、
  `final-main-legacy-desktop-memory.log`（6）全 PASS；
- `final-main-clippy.log` PASS、`final-main-arch.log` PASS（50/64/0）；
- 真实 Provider：`final-main-real-provider-app-zh.log` PASS（34.50s）、
  `final-main-real-provider-product-en.log` PASS（35.92s）。
