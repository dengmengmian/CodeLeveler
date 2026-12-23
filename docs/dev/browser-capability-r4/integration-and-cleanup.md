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

## 3. 清理执行（最终更新见文末）

- 本轮自有资源：R4 worktree、已合入的临时分支 `browser/r4-final-qualification`、测试浏览器（隔离 Brave 副本/DMG 分块/解压目录）、本地测试 fixture Server、测试 Profile/HOME/临时根目录、独立 `r4-muxlayer-probe` 探针 crate、Electron 验收临时目录与脚本、owned 测试进程。
- 不清理：主仓与 MindSpace 并行 worktree、MuxLayer 仓库、用户正式 Profiles/Cookies、用户既有 Safari/ego/browser 进程、系统已安装浏览器、`/opt/homebrew/bin/leveler` 正式安装与 Homebrew symlink；不使用 `git clean -fdx`。
- 安装版核对：`/opt/homebrew/bin/leveler --version` = `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，89,982,224 bytes；未变。

## 4. 状态

- 集成前：IMPLEMENTATION COMPLETE / VALIDATION COMPLETE / COMMITTED（分支）/ NOT INTEGRATED / 本地安装未替换 / NOT RELEASED。
- 最终 main commit/tree、清理结果和恢复验证在执行完成后由最终 docs-only 更新追加（不改变 production 源码）。
