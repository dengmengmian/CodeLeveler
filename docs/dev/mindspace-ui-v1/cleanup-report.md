# 清理报告（候选阶段）

## 状态

- `UI_V1_CLEANUP = NOT_STARTED`（等待用户视觉确认与本地 main 集成；按任务顺序，全部正式成果集成并完成最终 main 验证后执行）。
- 未触碰：main 工作区、其他任务 worktree（`CodeLeveler-mindspace-r0`）、`mindspace-ui-v1` 原分支/worktree、用户真实 Vault、旧 Memory 数据、`/opt/homebrew/bin/leveler`。
- 未 Push / Tag / Release。

## 已由各验收脚本自动清理

- 每次 Electron 验收使用独立临时 HOME/profile/workspace（`~/.leveler-*` / `/tmp/leveler-*`），脚本 `finally` 中 `app.exit(0)` + 清理临时目录（acceptance/closure/attention/graph10k/visual 均如此）。
- 浏览器 profile 位于上述临时目录，跑完即删；不触碰真实用户 profile。

## 待最终集成后清理

| 项 | 保留/清理 |
| --- | --- |
| 候选 worktree `CodeLeveler-mindspace-ui-v1-integration` 与分支 | 合入 main 后确认无未集成提交再删除 |
| UI V1 worktree `CodeLeveler-mindspace-ui-v1` 与已合入分支 | 确认无未集成提交后清理（保留历史提交，不重写） |
| 10k 测试数据集 `/tmp/leveler-ui-v1-10k-fixture` | 清理（由 r5_scale 测试数据，可重新生成） |
| 临时调试/构建日志 `/tmp/candidate-validation` | 清理 |
| 正式报告与证据 `docs/dev/mindspace-ui-v1/` + `evidence/` | 保留（脱敏后精确纳入提交） |
| 历史失败证据 | 保留（validation/summary.log 初次 rust-mindspace 失败、测试调试失败记录） |
| 设计参考 `docs/design/mindspace-ui-v1/` | 保留 |
| 用户真实 Vault / 旧 Memory 数据 / 其他 worktree | 保留，不触碰 |

## 最终结果

最终清理执行结果与残留进程检查在集成后的 `final-main-validation.md` / 本报告更新中记录。
