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
| （见下） | R3 docs/evidence/public docs commit（仅文档与 `.gitignore`，不改产品源码） |

## 最终产品候选与验证身份

- 产品 commit / tree：`4f190e137acaae76550cbbad50d134e9fb16ee04` / `95dda44e4e20e394cc5eb52f60a930dd2ff9aa61`
- 干净构建：`cargo build --release -p leveler-cli --bin leveler --locked`
- Binary version / SHA-256：`1.0.30 (4f190e137aca)` / `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc`
- 所有最终 Provider/Desktop/CLI/TUI/性能证据均基于该 SHA；Rust 真实浏览器测试由同一产品 commit 源码构建

## 主线集成

- 本地 main 在开发结束时仍为 `52b13935…`（无并行推进）。
- 集成方式：docs commit 后在主仓 local main 执行 fast-forward merge `browser/r3-session-profile-runtime`（无 push/tag/release）。
- 集成结果：见本文件末尾「集成完成事实」由收尾步骤补充。

## 清理

- 测试临时目录/Profile（`/tmp/r3-*`、测试 harness unique root）均由脚本/测试清理；未触碰用户真实 Browser Profile/Cookie。
- Desktop 测试用 `node_modules` 符号链接已删除，未进入 Git。
- 本轮无遗留 Server/Chrome 进程（最终检查见 `evidence/final-gates/cleanup.txt`）。
- 正式安装 `/opt/homebrew/bin/leveler` 保持 `1.0.30 (712a3e40b852)` SHA-256 `746674…`，未替换/未修改 Homebrew。
