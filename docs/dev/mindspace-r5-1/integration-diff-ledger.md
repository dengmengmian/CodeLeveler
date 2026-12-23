# R5.1 集成 Diff 账本（Integration Diff Ledger）

## 身份与祖先关系

| 项 | Commit | Tree | 说明 |
| --- | --- | --- | --- |
| Merge Base | `258e25c8` | — | R5.1 分支合并 main 时的共同基线 |
| main（补丁前） | `ecd7f5ca` | `e123d780acfcdab14688899a497018f7e6eff459` | 并行会话已提交的 TUI 归档工具图片画廊/欢迎标识改动（已推送 `origin/main`） |
| R5.1 原始候选 | `b625916b` | `6b758e8e57afc87e23ec7c6e214a436d18ab7565` | `8a59c3b0`（功能）→ `fbc2deab`（merge main `258e25c8`）→ `b625916b`（Desktop 验收脚本修正）；原始提交完整保留 |
| 隔离集成 Merge | `e518fcb9` | `5f9921838dc62ee9f6de6c434015ed8cbbf480c2` | parents：`ecd7f5ca`（main）+ `b625916b`（mindspace-r5-1）；`--no-ff`，不使用 squash/rebase |
| 集成候选校验点 | `8d54bd97` | `3707fd8192f7c642b05b82f821f73453cd0ea27b` | Merge + R5.1 历史报告/证据入版 + TUI 定向回归测试；本轮全部验收/构建对应此产品源码 |

## 两侧 Diff 与重叠文件

| 检查 | 结果 |
| --- | --- |
| main 相对 base 改动 | 20 个文件（`Cargo.lock`、`leveler-tui/Cargo.toml` + 18 个 TUI 源码/测试） |
| R5.1 相对 base 改动 | 41 个文件（Desktop、Protocol、Runtime/Storage、App、CLI、TUI `runtime_apply.rs`、Schemas、脚本） |
| 文件级重叠 | **仅 1 个**：`products/codeleveler/leveler-tui/src/reducer/runtime_apply.rs` |
| 合并冲突 | 无；`git merge-tree` 预检与 `git merge --no-ff` 均为 clean auto-merge |
| 合并结果相对 main | 41 个文件变更（完整保留 R5.1） |
| 合并结果相对 R5.1 | 20 个文件变更（完整保留 main 并行 TUI 提交） |
| 合并后 `runtime_apply.rs` blob | `5b5c2a4cd360944a33921b279077b1f00f2b37fc` |

## `runtime_apply.rs` 冲突审查

两侧修改的是互不相关的 match 分支，无同 hunk 冲突，也无可观察语义冲突：

1. **main 侧**（`RuntimeEvent::ToolCallImages`，合并后约 line 841）：把归档工具图片写入
   `state.transcript.set_tool_images(&id, images, error.is_some())`，并入 transcript 画廊。
2. **R5.1 侧**（`apply_runtime` 末尾 MindSpace typed events 分支，约 line 2157+）：把
   `MindSpaceBackupsLoaded/BackupFinished/BackupVerifyFinished/RestorePreflightLoaded/RestoreFinished/CutoverLoaded/CutoverFinished/UsageLoaded`
   加入 `crate::mindspace::apply_runtime_event(state, event)` 分发。
3. 合并后两处均存在；TUI 对当前未暴露的维护类事件沿用 `_ => {}` 安全忽略（不伪造成功/失败状态），既有
   `/memory`、状态/提案/资产/视觉事件分发未改动。
4. 新增定向回归 `reducer::history_replay_tests::maintenance_events_leave_the_tui_mindspace_state_untouched`
   （提交 `8d54bd97`）在 TUI 全量测试中通过；main 既有 `tool_images_*` 测试亦全部通过。

## 构建与协议契约

- `Cargo.lock`：main 仅新增 `leveler-tui` 对 `leveler-media` 的 workspace 依赖；R5.1 未改 lockfile；
  `cargo check --workspace --all-targets --all-features --locked --offline` 通过。
- Schemas：R5.1 的 `client_command` / `runtime_event` / `ui_session_snapshot` 生成文件随分支保留；
  `cargo test -p leveler-client-protocol --features schema --test schema_export` 3/3 通过。
- 报告与证据：R5.1 历史 `docs/dev/mindspace-r5-1/`（151 文件）经内容一致性与 SHA-256 复核后，
  以 `.gitignore` 精确白名单（仅该目录）纳入版本控制；原始 manifest/哈希不变。最终集成报告与
  `evidence/final-integration/` 在最终文档提交追加。

## 历史完整性

- R0–R4.1 的报告/证据目录仍在树中；R5/R5.1 原始分支提交对象保持可达。
- 未修改、未重写、未 squash `mindspace-r5-1` 提交历史；未触碰 main 并行提交 `ecd7f5ca` 的提交身份。
