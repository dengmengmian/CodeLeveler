# Legacy Memory Regression

环境：R2 worktree `mindspace-r2`，基线 `main = 8380b4f2fb5c2c3c5854001d851e9b7c94539b93`（R1 已合并）。所有命令均在临时/隔离数据目录，未读写真实 `~/.leveler/memory` 或 `~/Documents/MindSpace`。

| 范围 | 命令 | 结果（最终日志） |
| --- | --- | --- |
| MindSpace crate（R1 继承 + R2 扩展） | `cargo test -p leveler-mindspace` | PASS：41 unit + 6 forget + 1 perf + 9 proposal + 4 search + 12 vault = 73；`evidence/final-mindspace.log` |
| Legacy memory crate | `cargo test -p leveler-memory` | PASS：250 lib + 1 namespace（含新增 R2 layout/external plan/forget 测试）；`evidence/final-memory.log` |
| Legacy app integration | `cargo test -p leveler-app --test memory_integration` | PASS 28/28 |
| Legacy disabled isolation | `cargo test -p leveler-app --test memory_disabled_integration` | PASS 3/3 |
| Legacy app lib memory | `cargo test -p leveler-app --lib memory` | PASS 24/24 |
| Legacy TUI memory | `cargo test -p leveler-tui --lib memory` | PASS 38/38 |
| Legacy CLI memory | `cargo test -p leveler-cli --test memory_commands` | PASS 4/4 |
| Legacy manual review memory | `cargo test -p leveler-app --test manual_review memory` | PASS 2/2 |
| Desktop memory action | `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | PASS 6/6 |
| 架构门禁 | `./dev arch` | PASS：50 packages / 64 rules / 0 ratchet / 0 ratcheted exceptions |
| Clippy（4 改动 crate 全 targets） | `cargo clippy -p leveler-mindspace -p leveler-memory -p leveler-app -p leveler-cli --all-targets -- -D warnings` | PASS |

## 兼容性说明

- `CaptureStore::open`/`open_with_clock` 默认 `CaptureScopeLayout::legacy`（`LegacyV2` + legacy projection），legacy 测试全部通过；新增 `open_with_layout` 支持 MindSpace 独立 layout/format。
- `ConsolidationStore` 外部计划表为增量迁移，不改变 legacy topic commit 行为；legacy consolidation tests 通过。
- `Application::engine_for_session` 公共签名未变；新增 `engine_for_session_with_query` 内部传递当前 prompt 用于 recall；原 legacy prompt 注入分支仅在 `[mindspace].enabled=false` 时保留原样。
- `[mindspace].enabled=false`（默认）不创建 `mindspace/`；显式启用未初始化时 fail closed，不触碰旧 `memory/`。
- 架构规则新增 `leveler-runtime-host`/`leveler-server` 对 `leveler-mindspace` 的传递允许（经 `leveler-app`）；Runtime/Coding Domain 的 `runtime-domain-no-mindspace` 禁止规则保留；`leveler-mindspace` 仅依赖 `leveler-memory`。
- R1 并发 exchange 竞态（同 base 8 线程偶发 0 winner）已在 R2 修复（路径进程内 CAS 串行化），`exchange::concurrency_tests` 连续 20/20 通过（`evidence/final-exchange-stress.log`）；R1 其余断言和崩溃恢复测试全部保持通过。
