# R5 Final 基线（Baseline）

## 结论

本轮从最新已提交本地 `main` `7cd626aa2a4b21f7320bb6a25021e25186536c06`（Tree `71c5373db94864c5da74fb042e760070e85a0f75`）建立独立分支 `mindspace-r5-final` 与独立 Worktree `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-mindspace-r5-final`。R0–R5.1 全部正式提交是当前基线的祖先；R5.1 产品验收提交 `8d54bd97` 到 `7cd626aa` 之间仅修改 `docs/dev/mindspace-r5-1/`，产品源码树与 R5.1 验收提交一致。并行 UI V1 Worktree 同期存在，本轮未触碰其工作区。

## 起始 Git 状态（2026-12-23 UTC）

| 项 | 值 |
| --- | --- |
| 仓库根 | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler` |
| 远端 | `origin` `https://github.com/dengmengmian/CodeLeveler.git`；`gitcode` `https://gitcode.com/dengmengmian/CodeLeveler.git` |
| 分支 / HEAD | `main` / `7cd626aa2a4b21f7320bb6a25021e25186536c06` |
| Tree | `71c5373db94864c5da74fb042e760070e85a0f75` |
| 工作区 | clean（`git status --porcelain=v1` 为空） |
| 既有 Worktree | 主工作区 `main`；`CodeLeveler-mindspace-r0`（detached `c78171b7`）；并行 `CodeLeveler-mindspace-ui-v1`（`mindspace-ui-v1`，HEAD `7cd626aa`，存在未提交 Desktop UI 改动） |
| 本轮分支 / Worktree | `mindspace-r5-final` / `CodeLeveler-mindspace-r5-final`（从 `7cd626aa` 创建，未覆盖既有分支或目录） |

## 历史身份核对

| 历史身份 | 提交 | 核对 |
| --- | --- | --- |
| R5.1 Final Main | `7cd626aa2a4b21f7320bb6a25021e25186536c06` | 本轮起点 |
| R5.1 Final Tree | `71c5373db94864c5da74fb042e760070e85a0f75` | 与 `git rev-parse 'HEAD^{tree}'` 一致 |
| R5.1 Product Validation | `8d54bd978e475ba057e296cbe7563bbe74f10772` | `git merge-base --is-ancestor` 结果 0；`8d54bd97..7cd626aa` 仅 `docs/dev/` 变更（非 docs 文件 diff 0 行） |
| R5.1 Integration Merge | `e518fcb90a9c44bfd9c5b3883cc88b3fec039c65` | ancestor 成立 |
| R0–R5.1 报告与证据 | `docs/dev/mindspace-r0` … `docs/dev/mindspace-r5-1` | 全部存在；R5.1 共 202 文件（166 个 evidence 文件） |

## 验证环境

| 项 | 值 |
| --- | --- |
| OS | macOS 27.2.1（Darwin 27.2.0，arm64，16 核） |
| Rust | rustc 1.90.0 (1159e78c4 2025-09-14) / cargo 1.90.0 |
| Node / npm | v25.2.1 / 11.6.2 |
| Electron / Playwright | `products/codeleveler/desktop/node_modules`（隔离拷贝）Electron 44.5.1 / Playwright 1.63.0 |
| Obsidian | `/Applications/Obsidian.app` 1.9.12（隔离 `--user-data-dir` + HOME） |
| Provider | DeepSeek `deepseek/deepseek-flash`，通过 `api_key_env = DEEPSEEK_API_KEY`；密钥仅从 `~/.leveler/deepseek.env` 注入命令环境，不写入仓库/证据/日志 |
| 隔离 | 所有真实 Desktop/Obsidian/Restore 测试使用临时 HOME/Vault/State/workspace；未读取/修改用户真实 Vault，未替换 `/opt/homebrew/bin/leveler`；未 push/tag/release |

## 并行工作线隔离

| Worktree | 分支 | 本轮行为 |
| --- | --- | --- |
| `CodeLeveler` | `main` | 只读检查；集成前未修改其工作区 |
| `CodeLeveler-mindspace-ui-v1` | `mindspace-ui-v1` | 观察到未提交 Desktop UI V1 改动；本轮未写入、未切换、未清理，未修改其 `products/codeleveler/desktop/src/*` 等文件 |
| `CodeLeveler-mindspace-r0` | detached | 未触碰 |
| `CodeLeveler-mindspace-r5-final` | `mindspace-r5-final` | 本轮全部实现、验证、报告与证据 |