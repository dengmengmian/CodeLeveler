# 源码与候选身份

| 项 | 值 |
| --- | --- |
| Worktree | `<repo>` |
| Branch | `browser/r3-session-profile-runtime` |
| 开发基线（本地 main） | `52b139352fb83eac6e74a554c939b7d3adb8c7ad` |
| 本地 main 集成 commit / tree | `2e7ad4dd7e5f2d1a66a9bb22a04da9135e3d8cff` / `048d4cdb31d72bf0651c4238fbdb8f4613d693ea`（docs/evidence 提交；产品源码为 `4f190e13`） |
| 最终产品 commit | `4f190e137acaae76550cbbad50d134e9fb16ee04` |
| 最终产品 tree | `95dda44e4e20e394cc5eb52f60a930dd2ff9aa61` |
| 最终二进制 | `target/release/leveler` |
| Binary version | `1.0.30 (4f190e137aca)`（无 `-dirty`/UNTRUSTED） |
| Binary SHA-256 | `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc` |
| Binary size | 94,249,168 bytes |
| 构建命令 | 在 detached 干净 worktree（HEAD `4f190e13`，无未提交/未跟踪改动）执行 `cargo build --release -p leveler-cli --bin leveler --locked`，构建日志 `evidence/final-gates/clean-release-build.log`；产物复制到开发 worktree `target/release/leveler` 用于最终验收 |
| 正式安装版（未改动） | `/opt/homebrew/bin/leveler`，`1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，89,982,224 bytes |

## 祖先校验（均在最终 HEAD 上为 YES）

| 基线 | 结果 |
| --- | --- |
| R2 product `e2b6cba175f2f0e02976cf8e2d47870b1962e43e` | ANCESTOR |
| R2 local main `082829c7301c92ddba8ab35c9d917f91df89a027` | ANCESTOR |
| R3-A design `4b33a379` | ANCESTOR |
| R3-A integration `96e340fe` | ANCESTOR |
| R3-B0 product `d4dae8e68e5e96fd2d0000a5773a17e68d41d8d9` | ANCESTOR |
| 开发基线 main `52b13935…` | ANCESTOR |
| MindSpace worktree `c78171b74cdbe4b3860285ee9cf25080f61e2991` | 未修改，独立 worktree，保持原 HEAD |

## 本地提交

| Commit | 摘要 |
| --- | --- |
| `952a0aac` | `browser: isolate agent environments and side-effect outcomes`（核心能力、Agent/Tool 边界、App Profile 配置、R3-B/C/D 测试） |
| `21d82a97` | `cli,desktop: manage browser environments and cross-process conflicts`（CLI/Desktop/桥接/验收脚本） |
| `ec61cb2c` | `browser: attribute concurrent popups to their opener`（并发 Popup 归属修复 + 确定性测试） |
| `4f190e13` | `browser: satisfy workspace clippy lints`（最终产品 commit；clippy 清理，无行为变更） |

所有真实验收（Provider/Desktop/CLI/TUI/性能）记录同一二进制 SHA `a629b4da…`；Rust 真实浏览器测试由同一产品提交源码编译。
