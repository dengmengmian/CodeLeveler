# R5 Final 继承台账（Inheritance Ledger）

## 结论

R0–R5.1 的源码、契约、实现记录和历史证据完整保留并从 `7cd626aa` 继承。本轮没有重写 MindSpace 存储、Organizer 算法或 UI；只修复 R5 Final 审计中发现的可靠性/安全/路由缺陷并补充回归测试与证据。分类口径如下：

- **RE-RUN**：在最终候选源码上重新执行并保存本轮证据。
- **INHERITED（代码未变）**：核心实现与 `8d54bd97`/`7cd626aa` 一致，仅引用历史真实证据（明确标注未在本轮重跑）。
- **CHANGED + RE-RUN**：本轮修复了实现，必须重新验证。
- **NOT_RUN / DEFERRED / NOT_TESTED**：未验证，不计 PASS。

## 阶段继承表

| 阶段 | 主要提交 / 报告 | 本轮处理 | 依据 |
| --- | --- | --- | --- |
| R0 审计/架构 | `f99c5fed`；`docs/dev/mindspace-r0/` | INHERITED | 契约/架构文档未修改；`./dev arch` PASS |
| R1 知识底座/Vault 一致性 | `08b6cf89`、`a725d23d`、`8380b4f2`；`docs/dev/mindspace-r1/` | RE-RUN 测试 / INHERITED 报告 | `leveler-mindspace` 全测试、vault/forget/proposal/index 回归在本轮通过 |
| R2 自动记忆/治理 | `ad9606e5`、`5b148f20`；`docs/dev/mindspace-r2/` | CHANGED + RE-RUN | 修复 `/remember` fail-closed、Legacy 命令/CLI 写入 gate、Capture worker lost-wakeup；routing/switch/disabled/capture 回归重跑 |
| R2+ Organizer | `2821c6cc`、`25ee1248`；`docs/dev/mindspace-r2-organizer/` | INHERITED 算法 + RE-RUN 回归 | Prompt/Schema/Gate 文件未改；确定性 124 样本、prompt cost、真实 Provider 4 样本冒烟重跑 |
| R3 知识空间/Desktop/审批 | `a5e1d244`、`c3d37831`；`docs/dev/mindspace-r3/` | RE-RUN 真实 Desktop | `r3-mindspace-real.mjs` 最终源码重新运行 PASS（真实 Electron + DeepSeek） |
| R4 文档/多模态资产 | `350d4cc5`、`26438902`；`docs/dev/mindspace-r4/` | RE-RUN 真实 Desktop + 测试 | `r4-mindspace-real.mjs` 最终源码 PASS；r4_assets 回归通过 |
| R4.1 视觉/OCR | `971b02c7`、`a0b98642`；`docs/dev/mindspace-r4-1/` | RE-RUN 真实 Desktop + TUI PTY + 测试 | `r41-mindspace-vision.mjs`、TUI PTY、`r41_visual` 通过 |
| R5 备份/Cutover/Usage/规模 | `cfee61b4`、`05101ac1`、`b3c4c676`；`docs/dev/mindspace-r5/` | CHANGED + RE-RUN + INHERITED 20k | 修复 Restore 崩溃恢复/Forget 复活探测/active lease/备份权限/资产 Forget lease；1k/5k/10k 重跑，20k 历史证据继承（Reconcile/规模 harness 未改） |
| R5.1 桌面维护/成本/兼容 | `8a59c3b0`、`fbc2deab`、`e518fcb9`、`8d54bd97`、`7cd626aa`；`docs/dev/mindspace-r5-1/` | RE-RUN 真实闭环 + INHERITED 真实 A/B | `r51-mindspace-desktop.mjs`、`r51-obsidian-validation.mjs` 重跑 PASS；Organizer 124×3 与 Lifecycle 3×7 真实 A/B 继承（Organizer/Lifecycle 核心代码未改） |

## 关键历史证据继承分类

| 历史结果（R5.1） | 本轮状态 | 理由 / 本轮对应证据 |
| --- | --- | --- |
| Organizer 124 样本 × 3 轮真实 A/B：Total −30.94%、Fresh −67.05%、质量 97.6%、安全 100% | **INHERITED（代码未变）** | `knowledge-organizer-v1.md`、`knowledge-evolution-v1.md`、`organizer.rs`、`organizer_eval.rs`、`dream.rs` 与 `8d54bd97` 完全一致；本轮确定性 gate、prompt cost、真实 smoke 重跑通过 |
| Lifecycle 3 模式 × 7 任务真实 A/B：MindSpace vs Legacy Total −18.63%、Fresh −34.17% | **INHERITED（核心算法未变）** | 本轮修复仅涉及 fail-closed 路由、Legacy 写入拒绝与 capture worker 重入；MindSpace Capture/Dream/Recall 的 Prompt/Algorithm 未改；真实 Desktop R51/R3/R4/R4.1 重跑覆盖真实闭环 |
| Obsidian 1.9.12 26/26 历史证据 | **RE-RUN** | 最终候选源码重新运行 `r51-obsidian-validation.mjs`，26/26 PASS |
| Release 1k/5k/10k 规模与时延 | **RE-RUN** | 最终候选 Release 构建重新运行 `r5_scale` 1k/5k/10k（见 `performance-final.md`） |
| 20k raised cap / 20k 默认截断 | **INHERITED（未重跑）** | Reconcile/扫描上限逻辑未改；历史默认 10,000 截断与 raised 25,000 证据保留；仍披露默认不支持 20k |
| R5.1 Desktop/Obsidian/TUI 截图历史证据 | **保留 + 本轮重跑新证据** | 历史证据原样保留；本轮新证据位于 `evidence/desktop-real/`、`desktop-r3/`、`desktop-r4/`、`desktop-r41/`、`obsidian/`、`tui-pty.log` |
| Phase 6（24h Soak / 3 自然日 Dogfood） | **DEFERRED / NOT_RUN** | 用户明确暂缓；本轮未启动长时任务 |
| 完整 100 对话 / 10 编码任务矩阵 | **NOT_RUN** | 未将 3×7 烟雾结果冒充完整矩阵 |
| Windows / Linux、正式打包/签名/发布 | **NOT_TESTED** | 仅 macOS arm64 本地 V1 |

## 本轮源码改动清单（相对 `7cd626aa`）

| 文件 | 改动 |
| --- | --- |
| `capabilities/leveler-mindspace/src/backup.rs` | Restore journal/进程锁/scope lease/恢复流程、崩溃恢复与回滚、displaced/backup store 保护、Forget 复活检测扩展（asset/source/revision/visual/chunk）、Vault 文件备份期间消失处理、owner-only 权限 |
| `capabilities/leveler-mindspace/src/asset_import.rs` | `forget_asset` 持有 scope lease 直到 tombstone completion 结束 |
| `capabilities/leveler-mindspace/src/service.rs` | `open_existing` 打开前恢复中断的 Restore |
| `capabilities/leveler-mindspace/Cargo.toml` / `Cargo.lock` | 新增 workspace 既有依赖 `fs2` 用于 Restore 互斥锁 |
| `products/codeleveler/leveler-app/src/interactive.rs` | `/remember`、`QueryMemory`、Legacy `RunMemoryDream`/`FlushMemory`/`ToggleMemory`/`ForgetMemory`/`ReadMemoryFile` 在 MindSpace enabled 时 fail-closed（不触碰 Legacy） |
| `products/codeleveler/leveler-app/src/config_manager.rs` | 暴露 `mindspace_enabled()` 只读投影 |
| `products/codeleveler/leveler-app/src/mindspace/mod.rs` | 打开 Space 前恢复中断 Restore；Capture worker slot `rerun` 状态机修复队列丢失唤醒 |
| `products/codeleveler/leveler-app/src/mindspace/maintenance.rs` | Restore 预检统一由 capability 检查 active lease；Apply Restore 前恢复中断 Restore |
| `products/codeleveler/leveler-cli/src/memory_cmd.rs` | MindSpace enabled 时拒绝 Legacy `memory remember/forget` 写入 |
| `capabilities/leveler-mindspace/tests/r5_backup.rs` | 新增 6 个备份/恢复/Forget/权限回归测试 |
| `products/codeleveler/leveler-app/tests/mindspace_r5_final_routing.rs` | 新增单一路由/fail-closed 回归测试 |
| `products/codeleveler/leveler-cli/tests/mindspace_r5_commands.rs` | 新增 CLI Legacy gate 与真实 SIGKILL Restore 恢复测试 |
| `products/codeleveler/desktop/scripts/r3-mindspace-real.mjs` | 真实 Desktop R3 验收提示词明确禁止文件/工具副作用，保证 Organizer 提案路径稳定（测试脚本，不改变产品 UI） |

未改动：Organizer prompt/schema/gate 算法、Recall 算法、Reconcile 算法、MindSpace 存储 schema、Client Protocol 类型/Schema、Desktop UI 布局/编辑器/Graph/Reader/样式、Coding Agent Runtime。