# 集成、候选与清理记录（Phase 9）

## 仓库与状态

| 项 | 值 |
| --- | --- |
| Worktree | `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r5-1` |
| Branch | `mindspace-r5-1` |
| 起点 | main `a4358a53` |
| 合并 main 新提交 | `258e25c8`（feat(schedule): run periodic checks in the current session；自动合并无冲突） |
| 功能提交 | `8a59c3b0` feat(mindspace): close R5.1 desktop maintenance, cost and compatibility loop`（实际 hash `8a59c3b0`） |
| 合并提交 | `fbc2deabe68c5b800aad6cd34cc21674123710b8`（生产代码/最后候选二进制构建点；`leveler --version` = `1.0.30 (fbc2deabe68c)`） |
| 验收脚本修正提交 | `b625916be36debc546eede6385f48995728d6f33`（仅 `r51-mindspace-desktop.mjs` 提案选择修正，不改生产代码） |
| Branch 工作区 | 干净（`git status --short` 为空；构建产物/证据/内部文档由 `.gitignore` 排除） |
| 是否已 push | **否**（按任务要求不 push） |
| 是否合入本地 main | **否 / NOT INTEGRATED** |
| 是否替换 `/opt/homebrew/bin/leveler` | **否**（未安装） |
| 是否 tag/release | **否** |
| 状态判定 | **IMPLEMENTATION COMPLETE / VALIDATION COMPLETE（Phase 6 暂缓）/ COMMITTED / NOT INTEGRATED / NOT INSTALLED** |

## 为什么未合入本地 main

主工作区 `/Users/mengmian/Develop/app/CodeLeveler` 在本轮结束时：

- HEAD `258e25c8`；存在另一并行会话的 **20 条未提交改动**（17 个 TUI 源码文件 + `Cargo.lock` + 未跟踪 `leveler-tui/src/image_preview/` 等），其中 `products/codeleveler/leveler-tui/src/reducer/runtime_apply.rs` 与本分支改动同一文件（不同 hunk：并行会话改 `ToolCallImages`，本分支为新增 MindSpace typed events 补 no-op 分支）；
- 有正在运行的 daemon/TUI 进程（如 PID 21201/94963 等）使用该工作区；
- `git merge` 会因同文件未提交修改拒绝或要求 stash/覆盖；按“保留用户并行改动、禁止 stash、禁止覆盖”的规则，本轮**没有**在主工作区执行 merge/checkout/reset/commit，也没有尝试提交并行会话 WIP。

因此 main 保持原样。分支已经合并 main 的 `258e25c8`，在 main 清理或其并行会话提交后，可在主工作区执行快进/合并（例如在 main 的 WIP 被其 owner 收口后 `git merge --ff-only mindspace-r5-1`，或按团队流程合并分支）；**没有把这一操作伪装成已完成**。

## 候选产物

| 产物 | 路径 | 大小 | SHA-256 | 说明 |
| --- | --- | ---: | --- | --- |
| Release binary | `target/release/leveler` | 107,184,384 bytes | `ba7d0b6b1aba1feb9c00fa60931fa796ace7a3f52bdb1ca6d9cbcf06d4cbc0e8` | 从 `fbc2deab` 源码 `--offline --locked` 构建；已运行 `--version` |
| Debug binary | `target/debug/leveler` | 352,663,592 bytes | `40b8fc7b9c0637bba85e0c14afed15d6db27cd94d7ed3fcd1efd8341ae291db3` | 从 `fbc2deab` 构建；真实 Desktop/Obsidian/TUI PTY/CLI/Provider 验收使用 |
| 候选 manifest | `docs/dev/mindspace-r5-1/candidate-manifest.json` | — | 见文件 | 记录 commit、hash、状态与门禁摘要 |
| 证据 manifest | `docs/dev/mindspace-r5-1/EVIDENCE_MANIFEST.md` / `.json` | — | 见文件 | 证据目录/文件 hash 清单 |

生产代码在 `fbc2deab` 与分支 HEAD `b625916b` 间完全相同（仅 Desktop 验收脚本 6 行变更）；`b625916b` 后无生产代码变更。未把调试/测试二进制安装到系统路径。

## 清理

- 已清理本轮临时产物：`scripts/__pycache__/`（运行 PTY/soak 脚本生成）；`target/tmp/mindspace-r51-*` 临时工作区；OS 临时目录中 `mindspace-r51-lifecycle-home-*`、`leveler-r51-real-*`/`leveler-r51-real-work-*`、`leveler-r51-obsidian-*` 隔离 HOME（如仍存在则逐项删除，不动用户真实 HOME/Vault）；失败/成功 Desktop/Electron/Obsidian 验收子进程已退出（未终止用户原有 Obsidian 主进程或主仓库 daemon）。
- 保留：分支 worktree 及未跟踪的 `docs/dev/mindspace-r5-1/`（交付文档/证据被 `.gitignore` 排除，删除 worktree 会丢失交付物，故在 main 集成前保留）；`evidence/desktop-real-harness-failure.*`、`evidence/lifecycle/lifecycle-ab-prefix-english-config.json`、organizer 失败迭代日志作为诚实记录保留。
- 未改动：主仓库脏工作区、用户正式数据/配置、`~/.leveler`、`/opt/homebrew/bin/leveler`、远程仓库。

## 后续由用户/其他会话接手的动作

1. 处理 main 的并行 TUI 未提交改动（由该会话提交或清理），然后合入 `mindspace-r5-1`（预计可 fast-forward 到分支 merge commit + 脚本修正 commit；若 main 又有新提交需重新合并验证）。
2. 如需发布：走外部实验室 `release_check.py`/`rc_check.py`、多平台/长时 Soak 与 3 日 Dogfood（Phase 6 暂缓项），再按发布授权更新本机安装/远端。
