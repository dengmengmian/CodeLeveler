# MindSpace R3 · Knowledge Space Desktop & Interaction

状态：R3 实施与验收记录（专项分支 `mindspace-r3`，专项 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3`，基线本地 `main` = `50c70ab9`，完整继承 R0/R1/R2/R2+）。本目录的结论以专项 worktree 的真实测试日志与最终候选源码为准；未开始 R4。

## 1. 结论先行

- R3 在 R0–R2+ 的知识底座、Capture、Dream/Organizer、Proposal、Commit Authority 和 Index 之上完成了：
  - 完整 typed client protocol：`Query/List/Read/Search/Graph/Proposal/Issue/Note/AutoCommit/Health/Layout/Reassess` 查询与变更命令、相关事件、`query_id` 关联、内容哈希 CAS、权限/所有权边界、超时未知语义与重连重新查询。
  - 持久化 Attention/KnowledgeIssue：`defer`/`conflict` 评估持久保存，`no_op` 不成为待处理工作，支持去重、证据引用、审计历史、忽略/暂缓/解决/重开/受控重新评估及重启恢复。
  - 用户直接 Markdown 笔记创建、编辑、版本历史、历史恢复与保存冲突保护，全部经同一 `KnowledgeCommitAuthority`；`/remember` 在 MindSpace 激活时写入 MindSpace，不回写 Legacy Memory。
  - 默认关闭的低风险 Inbox 自动提交策略（`low_auto`）：仅对宿主确定性批准、目标为 canonical Inbox 的 `create_new` 生效；人工笔记覆盖、更新现有笔记与关系类提案永不自动提交。
  - Desktop 一级入口「知识空间」：总览、Space/目录/笔记浏览、Markdown 预览编辑、修订历史/恢复、冲突并排比较、审批中心（证据/可信等级/目标 Diff/审批/提交/冲突处理/重新评估）、待处理事项、真实图谱（Node / Relation / Wikilink 过滤）、设置/健康体检/布局迁移预检与应用、非模态提醒。
  - TUI `/memory` MindSpace 模式：状态、列表、预览、提案审核（批准/拒绝/暂缓/恢复/提交）、待处理事项动作与退出恢复。
  - CLI `mindspace notes/issues/auto-commit` 命令。
- 真实验收（均保留原始日志）：隔离 HOME/Vault 的真实 Desktop + 真实 DeepSeek Provider（中文/英文生成→审批/提交→搜索/图谱→新 session 双语 recall）、真实隔离 Obsidian GUI、真实 PTY 的 TUI 全链路、真实 Provider 的 R2 既有闭环。
- 未修改 FullAccess Shell 行为，不新增 Vault Shell 写隔离；该残余风险延续 R2 结论，不列为 R3 阻塞项。
- 未 Push、未打 Tag、未 Release、未替换 `/opt/homebrew/bin/leveler`。

## 2. 文档索引

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | R3 总结、关键缺陷修复、最终 Gate、剩余风险 |
| [implementation-ledger.md](implementation-ledger.md) | 文件级实现台账与职责边界 |
| [protocol-contract.md](protocol-contract.md) | Typed protocol、命令/事件、ID/哈希、权限与超时语义 |
| [assessment-attention.md](assessment-attention.md) | 持久化 defer/conflict 事项、去重、审计与受控重评 |
| [user-edit-and-remember.md](user-edit-and-remember.md) | 用户笔记创建/编辑/修订/恢复/CAS 冲突与 `/remember` |
| [approval-center.md](approval-center.md) | 审批中心、状态机、证据/Diff、冲突与低风险自动提交 |
| [desktop-knowledge-space.md](desktop-knowledge-space.md) | Desktop 知识空间实现、交互、安全边界 |
| [graph-and-navigation.md](graph-and-navigation.md) | 图谱数据、Wikilink/Relation 区分、Space/目录导航 |
| [tui-cli-integration.md](tui-cli-integration.md) | TUI `/memory` 与 CLI 命令、PTY 验收摘要 |
| [settings-and-health.md](settings-and-health.md) | 设置、Watcher/索引、健康体检、布局迁移 |
| [real-desktop-acceptance.md](real-desktop-acceptance.md) | 真实 Desktop 验收记录（确定性 + 真实 Provider） |
| [obsidian-gui-validation.md](obsidian-gui-validation.md) | 真实隔离 Obsidian GUI 验证 |
| [real-provider-acceptance.md](real-provider-acceptance.md) | 真实 DeepSeek Provider 验收（R3 + R2 回归） |
| [legacy-regression.md](legacy-regression.md) | Legacy Memory / Coding Agent 回归与 FullAccess Shell 边界 |
| [r4-readiness.md](r4-readiness.md) | R4 就绪度、未实现范围与残余风险 |
| [acceptance-matrix.md](acceptance-matrix.md) | 全部 Gate 与子项的 PASS/FAIL/PARTIAL/BLOCKED/NOT_TESTED |
| `evidence/` | 本候选的真实日志、结构化证据、历史失败记录与截图 |

## 3. 快速验证命令（隔离 HOME/Vault，不接触用户真实数据）

```bash
cargo test -p leveler-mindspace
cargo test -p leveler-mindspace --test r3_direct_and_attention
cargo test -p leveler-app --test mindspace_integration
cargo test -p leveler-client-protocol --features schema --test schema_export
cargo test -p leveler-cli --test mindspace_commands
cargo test -p leveler-tui --lib
cargo test -p leveler-app --test memory_disabled_integration --test memory_integration
./dev arch

cd products/codeleveler/desktop
npm run build
node --test test/*.test.mjs
node scripts/r3-knowledge-fixture.mjs
node scripts/r3-attention-desktop.mjs
node scripts/r3-mindspace-real.mjs   # 需要 DEEPSEEK_API_KEY；不读取/打印密钥
node --test test/security.test.mjs

python3 ../../../docs/dev/mindspace-r3/tui_pty_acceptance.py
node ../../../docs/dev/mindspace-r3/obsidian-validation.mjs
```

真实 Provider 测试通过生产 `api_key_env = "DEEPSEEK_API_KEY"` 解析密钥，证据和日志不包含密钥值。

## 4. 当前证据状态

- `evidence/final-rust-validation-2.log`：`cargo test -p leveler-mindspace` 全套、（修复测试字段后的）App MindSpace 集成 16/16、构建。
- `evidence/precommit-validation.log`：最终 Clippy、workspace check、Legacy Memory 回归、Schema、CLI、架构门禁。
- `evidence/tui-pty-final.log`：真实 PTY TUI 全流程通过。
- `evidence/fixture-desktop/r3-fixture-evidence.json`：Desktop 确定性全流程（含 runtime/bridge 断线恢复）。
- `evidence/attention-desktop/attention-evidence.json`：Attention 与审批冲突 UI 确定性验收。
- `evidence/desktop-real/r3-real-evidence.json`、`evidence/desktop-real-run-final.log`：真实 Provider Desktop 验收。
- `evidence/obsidian/obsidian-evidence.json`、`evidence/obsidian-run.log`：真实隔离 Obsidian 验收（历史 probe 失败记录保留于 `obsidian-probe.mjs` / 运行摘要，不删除）。
- `evidence/real-provider-r2-legacy.log`：真实 Provider R2 既有闭环回归。
- 历史失败记录保留：`evidence/tui-pty-first-attempt.log`、`evidence/desktop-real/r3-real-failure.png`、`evidence/attention-desktop/attention-failure.png` 等。
