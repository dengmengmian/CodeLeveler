# UI V1 并行接口契约（R5 Final → UI V1）

## 结论

R5 Final 在 `mindspace-r5-final` 分支完成，产品代码修复集中在 MindSpace Capability、App Runtime 路由与 CLI/维护路径；未改变 Desktop 知识空间布局、编辑器、Graph、Reader 或视觉样式，也未修改 Client Protocol 类型/Schema。UI V1 可在现有 `7cd626aa` Desktop 实现上继续开发，并在集成时消费本分支的 Runtime 行为与既有 typed 协议。两套工作线共享同一 Runtime/Authority 契约，不复制状态机。

## 隔离与所有权

| 工作线 | 分支 / Worktree | 本轮修改范围 |
| --- | --- | --- |
| R5 Final | `mindspace-r5-final` / `CodeLeveler-mindspace-r5-final` | `capabilities/leveler-mindspace/`、`leveler-app` 路由与维护、`leveler-cli` memory/cutover/backup 入口、测试、文档；Desktop 仅修改验收脚本 `scripts/r3-mindspace-real.mjs` 的提示词 |
| UI V1 | `mindspace-ui-v1` / `CodeLeveler-mindspace-ui-v1` | Desktop UI/窗口/编辑器/Graph/样式（本轮观察到未提交改动，未触碰） |

本轮未改动文件（UI V1 可直接沿用或在其分支覆盖）：

- `products/codeleveler/desktop/src/**`（含 `knowledge.mjs`、`renderer.mjs`、`styles.css`、`main.cjs`、`security.cjs`）
- `products/codeleveler/leveler-client-protocol/src/{command,event,mindspace,memory}.rs`
- `schemas/client_command.schema.json`、`schemas/runtime_event.schema.json`、`schemas/ui_session_snapshot.schema.json`
- `products/codeleveler/leveler-tui/`（本轮无源码改动）

## 稳定 Protocol 基线

Schema 文件 SHA-256（最终 R5 Final 提交树，Schema golden 3/3 通过）：

| 文件 | SHA-256 |
| --- | --- |
| `schemas/client_command.schema.json` | `47ed4dbc04e1fe16455f2ef80ac9ac997b0bf950237d5a2bffa03c0ab2f7b4d3` |
| `schemas/runtime_event.schema.json` | `6928ff6b06ea44a00c02b90325458090553e0508900dabe1612a28b64be24bd6` |
| `schemas/ui_session_snapshot.schema.json` | `01059f81caa44f596a43170dba91cabb5a560aae8f0e5ef1e55a4cfcddc09863` |

协议源文件 SHA-256：

| 文件 | SHA-256 |
| --- | --- |
| `leveler-client-protocol/src/mindspace.rs` | `a5b6ae1b46c01653f523afba896ed5e92fba9a7b3fec03aca92f7154420e9bb9` |
| `leveler-client-protocol/src/command.rs` | `77a0a9db88425a13ab00079642b26b33f2c6f624db231bcd4a643f42b61af47b` |
| `leveler-client-protocol/src/event.rs` | `c22e70c2ea8d7563197f402b6acbb1450b46160483b5f34a8eac8deb5672cc1d` |
| `leveler-client-protocol/src/memory.rs` | `9311a1ef7efeb36d03a32ed23d7ec7fcfb4044ee5ba5cff563545bca3c9b9281` |

### Model-facing typed commands（未变）

- 知识浏览/搜索/编辑/版本恢复：`QueryMindSpace`、`ListMindSpaceNodes`、`ReadMindSpaceNode`、`ReadMindSpaceRevision`、`SearchMindSpace`、`QueryMindSpaceGraph`、`CreateMindSpaceNote`、`UpdateMindSpaceNote`、`RestoreMindSpaceRevision`、`SetMindSpaceAutoCommit`。
- 提案/待处理：`ListMindSpaceProposals`、`ReadMindSpaceProposal`、`DecideMindSpaceProposal`、`CommitMindSpaceProposal`、`ReassessMindSpaceProposal`、`ListMindSpaceIssues`、`ReadMindSpaceIssue`、`DecideMindSpaceIssue`、`ReassessMindSpaceIssue`。
- 资料/视觉：`ListMindSpaceAssets`、`ReadMindSpaceAsset`、`SearchMindSpaceAssets`、`ImportMindSpaceAsset`、`RetryMindSpaceAsset`、`ExtractMindSpaceAsset`、`ForgetMindSpaceAsset`、`ProposeMindSpaceAsset`、`RequestMindSpaceVisualAnalysis`、`ConsentMindSpaceVisualAnalysis`、`CancelMindSpaceVisualAnalysis`。
- 运维：`QueryMindSpaceBackups`、`CreateMindSpaceBackup`、`VerifyMindSpaceBackup`、`PreviewMindSpaceRestore`、`ApplyMindSpaceRestore`、`QueryMindSpaceCutover`、`ApplyMindSpaceCutover`、`QueryMindSpaceUsage`、`QueryMindSpaceHealth`、`PreviewMindSpaceLayoutMigration`、`ApplyMindSpaceLayoutMigration`。
- Legacy Memory：`QueryMemory`、`ReadMemoryFile`、`RememberMemory`、`RunMemoryDream`、`FlushMemory`、`ToggleMemory`、`ForgetMemory`（行为契约见下）。

## R5 Final 行为变更（Runtime 侧，不要求 UI 改结构）

| 行为 | 契约 |
| --- | --- |
| `QueryMemory` | `[mindspace].enabled=true` 时始终返回 `rollout="mindspace"`（即使 Space 不可用导致 fail-closed：`enabled=false`、`capture_enabled=false`）；不投影 Legacy Memory 状态。`enabled=false` 且 Legacy rollout `off` 时保持既有 Legacy 投影。 |
| `RememberMemory`（`/remember`） | MindSpace enabled 时总路由到 MindSpace Inbox（不可用时失败关闭，不写 Legacy）；仅 MindSpace disabled 时写 Legacy（`rollout=off` 的显式 remember 例外保持）。 |
| Legacy 管理命令 | `RunMemoryDream` / `FlushMemory` / `ToggleMemory` / `ForgetMemory` / `ReadMemoryFile` 在 MindSpace enabled 时返回 `ok=false`（`error`/`message` 含 `MindSpace is enabled`），不读取/修改/启动 Legacy 管线。 |
| Restore 预检 | `PreviewMindSpaceRestore` / capability `restore_preflight` 统一检查目标 state 的 active scope lease、pending 中断 Restore journal；`ok=false` + `blockers`（原有字段）说明。 |
| Restore 执行 | Restore 需要 `replace_existing`；支持崩溃恢复（journal/锁），成功后在 `displaced_vault/displaced_state` 返回唯一命名 `.r5-pre-restore-*-op_...-*` 路径；仍保留既有字段与 warning。 |
| Restore/Forget | 恢复预检新增检测 asset/source/revision/visual/chunk 级 Forget 复活风险（`forget_revival_risks` 字段结构不变，`matched_by` 值扩展）；默认阻断，显式 `allow_forget_revival` 覆盖。 |
| Capture/Dream | 修复 Capture worker 退出窗口丢失新 turn 的 wakeup；同一 Session 连续 turn 最终均进入 Capture/Dream，不新增事件类型或改变事件 payload。 |
| 备份权限 | 备份 payload 目录 `0700`、文件 `0600`（Unix）；不改变 manifest 字段。 |
| CLI `leveler memory remember/forget` | MindSpace enabled 时返回非 0 与错误消息，不写 Legacy；`status/show` 仍只读 Legacy（诊断用途，不参与 Runtime 注入）。 |

UI V1 的既有 `knowledge.mjs` 不需要改字段即可继续工作；如需呈现恢复中断/备份权限等细节，只使用现有 `warnings`/`blockers`/字段。

## 集成顺序与基线

1. R5 Final 的 Runtime/Protocol 行为先合入本地 `main`（本轮优先级高于 UI V1；主工作区 clean，UI V1 改动仅在其独立 Worktree）。
2. UI V1 合入前先 rebase/merge 最新 `main`，保持 Client Protocol/Schema 不变；UI V1 自有 Desktop 改动与 R5 Final 无文件冲突（R5 Final 未改 `desktop/src/**`）。
3. 集成验证至少包含：`./dev arch`、Schema golden、Client Protocol、MindSpace/App/CLI/TUI 选定回归、真实 Desktop + Obsidian + TUI PTY（最终候选构建）。
4. 已知现有 Desktop UI 刷新行为：状态轮询/新事件到达时页面整页重渲染，真实 R3 验收中观察到两次 Playwright 点击标签页时的 DOM detach/pointer intercept（后端数据与事件无错误，失败截图保留；重复执行可通过）。该交互稳定性属于 UI V1 重设计范围，本轮未修改其布局/渲染实现；验收脚本未加入等待/重试逻辑以保持对现有 UI 行为的真实观测。