# 清理报告（最终）

## 状态

`UI_V1_CLEANUP = PASS`（最终 main 集成与复验完成后执行；执行日志：`evidence/final-main/validation/cleanup.log`）。

- 未 push / tag / release；未替换 `/opt/homebrew/bin/leveler`；未进入 R6。
- 未触碰用户真实 Vault、旧 Memory 数据、`/opt/homebrew/bin/leveler`、`CodeLeveler-mindspace-r0` worktree、其他任务临时数据。

## 清理执行结果

| 项 | 结果 |
| --- | --- |
| `CodeLeveler-mindspace-ui-v1-integration` worktree / `mindspace-ui-v1-integration` 分支 | 删除前确认工作区 clean 且为 main 祖先（`c03bb6ed`）→ `git worktree remove` + `git branch -d` 成功；历史提交保留在 main |
| `CodeLeveler-mindspace-ui-v1` worktree / `mindspace-ui-v1` 分支 | 删除前确认 clean 且为 main 祖先（`b8fed347`）→ 删除；历史提交保留在 main |
| 10k 测试数据集 `/tmp/leveler-ui-v1-10k-fixture` | 已删除（可由 `r5_scale` 重新生成） |
| 临时校验/调试数据 | `/tmp/candidate-validation`、`/tmp/final-main-validation`、`/tmp/visual-fix`、`/tmp/candidate-debug-profile`、`/tmp/candidate-debug-home`、`/tmp/candidate-debug-build.log`、`/tmp/final-main-validation.sh`、`/tmp/final-main-validation-progress.log`、`/tmp/scan-test.*` 已清理 |
| Electron 临时 profile/workspaces | `~/.leveler-{attention,final-visual,graph10k,ux-closure,ui-v1}-*`、`/tmp/leveler-{attention,graph10k,ux-closure,ui-v1}-work-*`、`/tmp/leveler-final-visual-work-*` 已清理（各脚本 `finally` 也会自行清理） |
| 残留进程 | `desktop-bridge`、各 MindSpace Electron 验收脚本：0 残留（`ps` 检查） |
| worktree 列表（清理后） | 仅 `CodeLeveler`（main）与 `CodeLeveler-mindspace-r0`（detached HEAD，未触碰） |
| 本地分支 | `main`；`mindspace-ui-v1-integration`、`mindspace-ui-v1` 已合入并删除；`origin/main` 仍为 `3f80046d`（未 push） |
| 通用 `/tmp/leveler-*` 目录 | 其他任务/既有运行目录未清理（不在本任务范围） |

## 保留项

| 项 | 说明 |
| --- | --- |
| 正式报告与证据 `docs/dev/mindspace-ui-v1/` + `evidence/` | 保留；最终 main 证据在 `evidence/final-main/`，截图/JSON 目录已更新为最终 main 运行输出 |
| 历史失败证据 | 保留：`evidence/final-main/validation/history-c03bb6ed-visual-failure/`（审核轮询滚动重置）、候选阶段首次备份 walk race 失败日志、旧 UX 快照 |
| 设计参考 `docs/design/mindspace-ui-v1/` | 保留 |
| 用户真实 Vault / 旧 Memory / 其他 worktree / 历史分支提交 | 保留，不触碰 |
| 旧 R3/R4/R4.1/R5.1/Attention 脚本 | 保留原文件（不在当前入口/必跑），见 README |