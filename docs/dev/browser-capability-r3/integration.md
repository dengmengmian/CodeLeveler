# 提交、主线集成与清理

> 本文件在集成/清理完成后记录最终事实。

## 分支与基线

- 开发 worktree：`<repo>`
- Branch：`browser/r3-session-profile-runtime`（从本地 main `52b139352fb83eac6e74a554c939b7d3adb8c7ad` 创建；开发期间未修改主仓）
- 另一并行 worktree：`CodeLeveler-mindspace-r0`（detached `c78171b74cdbe4b3860285ee9cf25080f61e2991`）未修改

## 本地提交列表

| Commit | 内容 |
| --- | --- |
| `952a0aac` | core browser session/environment ownership + side-effect semantics + Host profiles + tests |
| `21d82a97` | CLI/Desktop environment management + conflict scripts |
| `ec61cb2c` | concurrent popup opener attribution fix + regression test |
| `4f190e13` | workspace clippy lint cleanup（**最终产品 commit**） |
| `2e7ad4dd` | `docs: record R3 browser capability closure and evidence`（R3 docs/evidence/public docs/.gitignore，仅文档，不改产品源码） |
| （cleanup record follow-up） | 本文件收尾更新 + `evidence/final-gates/cleanup.txt`（主线 local commit，仅文档） |

## 最终产品候选与验证身份

- 产品 commit / tree：`4f190e137acaae76550cbbad50d134e9fb16ee04` / `95dda44e4e20e394cc5eb52f60a930dd2ff9aa61`
- 干净构建：`cargo build --release -p leveler-cli --bin leveler --locked`
- Binary version / SHA-256：`1.0.30 (4f190e137aca)` / `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc`
- 所有最终 Provider/Desktop/CLI/TUI/性能证据均基于该 SHA；Rust 真实浏览器测试由同一产品 commit 源码构建

## 主线集成

- 本地 main 开发结束时仍为 `52b139352fb83eac6e74a554c939b7d3adb8c7ad`（无并行推进、工作区干净）。
- 集成方式：在主仓 local main 执行 `git merge --ff-only browser/r3-session-profile-runtime`（从 `52b13935` 快进到 `2e7ad4dd`；无 push/tag/release）。
- 集成结果：本地 main HEAD `2e7ad4dd7e5f2d1a66a9bb22a04da9135e3d8cff`，main tree `048d4cdb31d72bf0651c4238fbdb8f4613d693ea`；包含全部 4 个产品提交（产品 commit/tree `4f190e13…` / `95dda44e…`）与 docs/evidence。之后仅追加本文档收尾与 cleanup.txt 的 docs-only commit（产品源码不变，最终 main HEAD 见 `git log -1` / 最终交付报告）。
- 最终验证产品源码身份与集成后 product tree 一致；无未合并有效成果。

## 清理（已完成，证据 `evidence/final-gates/cleanup.txt`）

- Worktree：删除本轮开发 worktree `CodeLeveler-browser-r3` 及 detached 干净构建 worktree `/private/tmp/r3-clean-build`；剩余 main 与 `CodeLeveler-mindspace-r0`（HEAD 仍 `c78171b7…`）。
- 分支：删除已完全合并的 `browser/r3-session-profile-runtime`（`git branch -d`）；当前仅 local `main`。
- 进程：`ps` 检查无本轮 Chrome/Server/leveler 测试进程；无遗留监听 Server；测试 Browser Profile 已由各脚本清理。
- 临时文件：本轮 `/tmp` 验收脚本/结果目录已删除；Desktop 测试 `node_modules` 符号链接已移除，未进入 Git。
- 正式安装 `/opt/homebrew/bin/leveler` 保持 `1.0.30 (712a3e40b852)` SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，未替换/未修改 Homebrew/正式安装。
- 主仓状态：clean（cleanup.txt 已提交后）；无 push/tag/release。
