# R1-B 集成与清理

## 基线身份

- canonical repository：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler`
- git common dir：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git`
- remotes：`origin https://github.com/dengmengmian/CodeLeveler.git`、`gitcode https://gitcode.com/dengmengmian/CodeLeveler.git`
- 起始本地 main：`ce744431c01e670d2d52455b692f6d4d364c8c89`，tree `19306df496d40d7c7d6c264afe4dda971c70121a`（已包含 R1-A 成果与文档）
- 分支：`browser/r1b-zero-config-discovery`
- Worktree：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r1b`
- 安装版：`/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（未替换/未改 symlink）

## 本地提交与候选构建

- 产品提交：`d1db043a344e52f155b599a13b6f1fc3103dca84`（主体）+ `0af443adb498b8664c7bdc93990165beade67449`（host-neutral 文案最终提交）
- 最终 product tree：`a78c4f9a47fe5e2043a37becdbf08a36494d8419`
- 提交前/后门禁：fmt、workspace check、workspace clippy -D warnings、workspace tests、tools/app 库测试、`./dev arch`、JS syntax、Desktop real Electron、真实浏览器/OS 发现、真实 Provider 零配置与默认失败全部通过。
- 候选构建：`CARGO_PROFILE_RELEASE_STRIP=false env -u NODE_OPTIONS cargo build --release --locked -p leveler-cli --bin leveler`（干净源码处于最终产品提交）
- 候选二进制：`target/release/leveler`，`1.0.30 (0af443adb498)`，SHA-256 `c796895a06b921ccd8e5f792b5123e58cdd02e4d817818cd7a8f21ce90701e30`
- 候选上的最终真实浏览器/OS 发现/Provider/Desktop 验收均已运行；未使用旧安装版或 dirty 源码。

## 集成流程

1. 产品提交后工作树保持干净构建候选；文档/证据提交只含文本/脱敏截图，不改产品源码。
2. main 仍基于起始 commit；通过 `git merge --ff-only browser/r1b-zero-config-discovery` 快进集成，不 reset/不重写历史/不 push。
3. 集成后验证 main 包含 R1-A 成果、R1-B 产品提交与文档提交；核对产品 tree 与候选构建对应；若产品源码变化则重验。
4. 清理：确认已合入、无未提交重要结果、证据保留后，移除本专项 Worktree、已合并分支与临时资源（fixture server/Profile/临时 HOME/workspace/provider 日志/Desktop node_modules symlink）；不删除其他 Worktree/并行成果。

## 最终记录

- LOCAL_COMMIT：PASS（实现 `d1db043a` + 文案 `0af443ad`）
- LOCAL_MAIN_INTEGRATION：见集成后更新
- CLEANUP：见清理后更新