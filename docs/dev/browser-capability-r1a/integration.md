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

## 最终状态（集成后更新）

- LOCAL_COMMIT：PASS（`27fca3fb`）
- LOCAL_MAIN_INTEGRATION：见下方最终记录
- CLEANUP：见下方最终记录