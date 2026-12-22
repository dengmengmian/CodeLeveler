# R1-A 集成与清理

## 基线身份

- canonical repository：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler`
- git common dir：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git`
- remotes：`origin https://github.com/dengmengmian/CodeLeveler.git`、`gitcode https://gitcode.com/dengmengmian/CodeLeveler.git`
- 起始本地 main：`c78171b74cdbe4b3860285ee9cf25080f61e2991`，tree `66989b25cfe3bbb15a6594ef8754ec12d38bca81`
- 分支：`browser/r1a-reliability-safety`
- Worktree：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r1a`
- 安装版：`/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（未替换/未改 symlink）

## 本地提交与候选构建

- 产品提交：`27fca3fb5313539481cce680f7a264fc5114cd69`，tree `9d2c3fe4c16d2992e487ccb4a948ef4a64f974a3`
- 文档/证据提交：本目录随 R1-A 分支显式纳入本地提交（`docs/dev` 其余内容不强制添加）。
- 提交前门禁：`cargo fmt --all -- --check` PASS；`cargo check --workspace --all-features --locked` PASS；`cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` PASS；workspace 确定性测试 PASS；`leveler-tools` 472 lib / `leveler-app` 781 lib PASS；`./dev arch` PASS；`cargo test -p leveler-browser` PASS（56 lib + 6 selection）。
- 候选构建：`CARGO_PROFILE_RELEASE_STRIP=false env -u NODE_OPTIONS cargo build --release --locked -p leveler-cli --bin leveler`（干净源码处于上述提交）
- 候选二进制：`target/release/leveler`，`1.0.30 (27fca3fb5313)`，SHA-256 `96c19e6f8144b39388966d307bd0b3b61dfa7e824c8dd4c1aafd16b23607e7ac`
- 候选上的最终真实浏览器/真实 Provider 验收均已运行（见 real-browser.md / real-provider.md）；未使用旧安装版或未提交 dirty 二进制。

## 集成流程

1. 产品提交后工作树保持干净构建候选；文档/证据提交只含文本，不改产品源码。
2. main 仍基于起始 commit；通过 `git merge --ff-only browser/r1a-reliability-safety` 快进集成本地 main，不 reset/不重写历史/不 push。
3. 集成后验证 main 包含产品提交与文档提交，并核对 `main` 产品源码 tree 与候选构建对应；main 若有变化重新验证受影响范围。
4. 清理：确认提交已合入、工作树无未提交重要结果、证据已保留、Worktree 属于本轮后，删除本专项 Worktree 与已合并的本地分支；清理临时 Chrome Profile、fixture server、临时 HOME/workspace/provider 日志目录（保留本目录脱敏证据）；不删除其他 Worktree/并行成果。

## 最终记录

- LOCAL_COMMIT：PASS（产品提交 `27fca3fb5313539481cce680f7a264fc5114cd69`；R1-A 文档/证据提交 `d0aa93abcc13ab79a2b8e3bd2bc4ca5be1062575`）
- LOCAL_MAIN_INTEGRATION：PASS。`git merge --ff-only browser/r1a-reliability-safety` 将本地 main 从 `c78171b7` 快进到 `d0aa93ab`；`git merge-base --is-ancestor 27fca3fb... HEAD` 与 `d0aa93ab... HEAD` 均为真。快进未改变产品源码（main 产品 tree 仍为 `9d2c3fe4c16d2992e487ccb4a948ef4a64f974a3`），候选二进制身份保持有效。此后仅新增本报告状态记录文本提交（不改产品源码）。
- 集成后核验：main 工作树无用户/其他专项未提交改动被覆盖；并行专项无新增 commit 需合并；未 push/tag/release；未修改安装版或 Homebrew symlink。
- CLEANUP：见本轮最终清理记录（删除本专项 worktree/branch 与 `/tmp` 临时 fixture/profile/Provider 日志；保留本目录脱敏证据）；清理后核对 main 仍包含 R1-A 成果、`/opt/homebrew/bin/leveler` 未变化、无本轮 Chrome/safaridriver 进程与临时服务残留。
- 清理执行记录：fixture server 停止；`/tmp/r1a-provider`、`/tmp/r1a-final-provider`、`/tmp/r1a-baseline-provider` 与临时 wrapper/日志删除；worktree `CodeLeveler-browser-r1a` 移除；本地分支 `browser/r1a-reliability-safety` 删除；另一专项 worktree 未动；无残留 Chrome/safaridriver/fixture 进程；安装版 SHA-256 未变。详见 `evidence/cleanup.txt`。
