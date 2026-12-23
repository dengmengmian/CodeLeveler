# 并行 Worktree 与运行进程安全记录

## 检查时真实状态（本轮开始）

| 项 | 事实 |
| --- | --- |
| main HEAD | `ecd7f5ca98024038f6163be6343d8af58de876c5`（Tree `e123d780acfcdab14688899a497018f7e6eff459`） |
| main 工作区 | **干净**（`git status --porcelain=v1` 为空）；上一轮记录的并行未提交 TUI WIP 已由并行会话提交为 `ecd7f5ca` 并推送至 `origin/main` |
| 并行提交内容 | `feat(tui): render archived tool images in a conversation gallery`：TUI 归档工具图片画廊、欢迎标识缩放，20 文件（含 `runtime_apply.rs`、`Cargo.lock`） |
| main 与 R5.1 关系 | merge-base `258e25c8`；main 领先 1 个并行提交 `ecd7f5ca`；R5.1 领先 3 个提交（`8a59c3b0`/`fbc2deab`/`b625916b`） |
| R5.1 worktree | `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r5-1`，分支 `mindspace-r5-1`，干净 |
| 其他 worktree | 无（仅 main + R5.1） |
| 运行中的相关进程 | PID 21201（`/opt/homebrew/bin/leveler ... --repo /Users/.../CodeLeveler serve`，2026-12-22 启动）；PID 44488（`leveler`）；PID 94963（`leveler resume ...`）；PID 94238（AI-Media daemon） |

## 边界行为

- 未在主工作区执行任何 `reset` / `clean` / `stash` / `checkout --` / `restore` / 强制分支切换 / 强制更新 main ref。
- 未覆盖任何 main 未提交文件（本轮期间 main 一直保持干净）；未提交并行改动（其已由 owner 提交）。
- 未向 PID 21201/44488/94963/94238 发送终止/重启信号；最终复核 PID 保持不变。
- 未删除其他任务 Worktree（不存在的除外）；未修改 `/opt/homebrew/bin/leveler` 或用户真实 HOME/Vault/配置。
- 独立集成在新建 `/Users/mengmian/Develop/app/CodeLeveler-r5-1-integration` + 分支 `mindspace-r5-1-integration` 中进行，起始点 `ecd7f5ca`。
- 所有构建使用独立 `CARGO_TARGET_DIR=/Users/mengmian/Develop/app/CodeLeveler-r5-1-integration/target`；未写入 main 的 `target/`（期间观察到 main `target/` 被外部进程移除，非本轮命令）。

## 磁盘回收说明（透明记录）

- 集成初期 APFS 容器仅剩约 3–10Gi；本轮回收了已完成 R5.1 阶段的构建缓存 `CodeLeveler-mindspace-r5-1/target`（其源码/分支/报告/证据已在候选提交中），未触碰 main 工作区或运行进程。
- 容器随后由外部清理释放空间（>80Gi 可用），不影响本轮验证。

## 清理动作（集成成功后）

| 对象 | 动作 | 验证 |
| --- | --- | --- |
| R5.1 Worktree `CodeLeveler-mindspace-r5-1` | `git worktree remove --force` | 目录移除；分支 `mindspace-r5-1` 保留指向 `b625916b`；151 个历史 docs 已在 main 树中 |
| Desktop 真实验收启动的测试专用 runtime 子进程（PID 31486） | `kill -TERM`（仅该测试临时实例，非用户 daemon） | 进程退出；不涉及 PID 21201 等用户进程 |
| 测试临时 HOME/workspace | 删除 `/Users/mengmian/.leveler-r51-real-CRY2RY`、`.../T/leveler-r51-real-work-DhmFkG` | 无残留 |
| TUI PTY 临时目录（本轮） | 删除 `/tmp/r41tui-lq46_gsv` | 无本轮新增残留；更早历史临时目录未触碰 |
| 集成 Worktree / 分支 | 最终文档/身份提交后 `git worktree remove --force`、删除临时分支 | 见 `final-provenance.md` |
| 最终二进制 | 复制到稳定路径后随集成 Worktree 清理保留 | 见 `final-provenance.md` |

## 判定

- `PARALLEL_WORKTREE_SAFETY = PASS`
- `MAIN_WIP_PRESERVED = PASS`（并行提交 `ecd7f5ca` 为合并提交父提交，内容零丢失）
- `DAEMON_UNTOUCHED = PASS`
