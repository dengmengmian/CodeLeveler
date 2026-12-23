# 集成与清理记录

## 1. 基线与提交链

| 项 | 值 |
| --- | --- |
| 基线 main | `4ebac42f40b208ba6ba5cd83268ef9a0424a6830`，tree `2e5d52ad8ff510c607cbbbe5500af37663a03d81`（R3 最终 main） |
| R3 产品 / R3-B0 / R2 祖先 | `4f190e13…` / `d4dae8e6…` / `e2b6cba1…`，均为 R4 基线祖先（`git merge-base --is-ancestor` YES） |
| R4 开发 worktree / 分支 | `CodeLeveler-browser-r4` / `browser/r4-final-qualification`（基于基线，2026-12-22T16:33Z 本地创建） |
| R4 产品/测试提交 | `a2b00cc9` → `9f16aacc` → `4454c47a` → `cffadb9d` → `2a7f2dee` → `f22eacfc` → `f564963b`（最终候选） |
| 并行工作 | 主仓开发期保持 `4ebac42f` clean；MindSpace worktree `CodeLeveler-mindspace-r0` HEAD `c78171b74cdbe4b3860285ee9cf25080f61e2991` 未触碰；MuxLayer 仓库/vendored CUA Driver 未改 |

## 2. 最终候选与主集成

- 最终候选：`f564963bb2634df8ec76adcce792af4b0e933ced` / tree `94463aa1b5d57cd3b45985b2b1c2b3f68ed0fa25`；release 二进制 `1.0.30 (f564963bb263)` / SHA-256 `82c71f578d53bb558411a69d1a540b0673f48f57fe14379f5eb412008c60255f` / 108,839,464 bytes。
- 候选后的改动仅：`.gitignore` R4 证据 allowlist、`docs/USAGE.md` 与 `docs/USAGE.zh-CN.md` 的描述澄清同步、`products/codeleveler/desktop/scripts/r4-browser-task.mjs` 验收脚本清理强化，以及 `docs/dev/browser-capability-r4/` 报告与脱敏证据。无 `src/`、`runtime/`、Cargo 依赖、schema 或权限变化；release 二进制不需重建。
- 集成方式仅本地 fast-forward：主仓 clean 时 `git merge --ff-only browser/r4-final-qualification`，不 rewrite、不 reset、不 rebase、不覆盖并行成果。不 push、不打 tag、不 release、不替换正式安装版。
- 集成结果：本地 main 已 fast-forward 到 `0bda824152ad31743ba0b53496c8fc4f5e3393ad`（tree `ad1308093a8cf152167eeab0505d2a364a2f5757`）；包含 `f564963b` 候选、`d3b1b37d` 验收脚本清理、`e3eede37` 文档/证据与 `0bda8241` 证据日志恢复。`git diff --stat f564963b..0bda8241 -- capabilities/leveler-browser/src domains/coding/leveler-tools/src runtime products/codeleveler/leveler-*/src` 为空；产品目录唯一差异是验收脚本 `products/codeleveler/desktop/scripts/r4-browser-task.mjs`（非 runtime）。

## 3. 清理执行（已完成）

- 已清理本轮自有资源：R4 worktree `CodeLeveler-browser-r4` 已移除；已合入的本地分支 `browser/r4-final-qualification`（tip `0bda8241`，删除前验证为 HEAD 祖先）已删除；隔离官方便携 Brave 副本/DMG 分块/未挂载临时目录、独立 `r4-muxlayer-probe` 探针 crate、本地 fixture Server/临时 Server、测试 Profile/HOME/临时根目录（`r4-*`）、Electron/验收临时目录与已用完临时脚本/日志均已清理（首批 43 项释放 1,663.3 MB + 166 项小文件释放 5.09 MB）；无 owned 浏览器/Server/Electron/leveler 测试进程残留（抽查 `ps` 为空）。
- 未清理且保留：主仓与 MindSpace worktree `c78171b7`、MuxLayer 仓库、用户正式 Profiles/Cookies、用户既有 Safari/ego/browser 进程与其他会话的 leveler 守护进程（AgentGate/test-void）、系统已安装浏览器、`/opt/homebrew/bin/leveler` 正式安装与 Homebrew symlink；未使用 `git clean -fdx`。
- 安装版核对：`/opt/homebrew/bin/leveler --version` = `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，89,982,224 bytes；未变。

## 4. 状态（完成时）

| 状态 | 值 |
| --- | --- |
| IMPLEMENTATION COMPLETE | 是（R4 macOS 范围） |
| VALIDATION COMPLETE | 是（最终候选真实证据 + 最终源码确定性门禁） |
| COMMITTED | 是（本地提交；无 push/tag/release） |
| INTEGRATED | 是（仅本地 main：源/证据集成 `0bda8241` tree `ad130809…`；最终文档清理提交仅 docs/HTML，不改变 production） |
| INSTALLED | 否/保持原正式安装 `1.0.30 (712a3e40b852)` 未替换 |
| RELEASED | 否（NOT_GO） |

- 清理与恢复验证证据：`evidence/final-gates/cleanup.txt`。最终 main HEAD/tree（含本文最终 docs-only 更新）在最终答复与本地 `git rev-parse` 记录；production 路径自 `0bda8241` 未变。未 push：`origin/main` 仍为基线 `4ebac42f`。
- 最终文档：本目录 32 个 Markdown 文档 + `final-report.html` + `evidence/` 脱敏文件；`final-report.html` 为自包含离线中文 15 节，已用 Playwright/真实 CFT 在 390/1000/1400 宽度及浅/深色渲染检查（无水平溢出）。
