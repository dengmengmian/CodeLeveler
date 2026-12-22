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

- LOCAL_COMMIT：PASS（实现 `d1db043a` + 文案 `0af443ad`；文档/证据 `bbe4f693`）
- LOCAL_MAIN_INTEGRATION：PASS。`git merge --ff-only browser/r1b-zero-config-discovery` 将本地 main 从 `ce744431` 快进到 `bbe4f6938d086a21a5199a8df9bdcffe3f66ca4e`（tree `69d0488dca7124aff86e0a89b19abaf3efb6a9cc`）；`git merge-base --is-ancestor` 核验 R1-A 产品 `27fca3fb`、R1-A 文档/清理 `ce744431`、R1-B 产品 `0af443ad`、R1-B 文档 `bbe4f693` 均为 HEAD 祖先。`git diff --stat 0af443ad HEAD -- . ':!docs/dev'` 为空，main 产品源码与候选构建提交一致，无需重验产品代码。此后仅追加本目录脱敏文本/清理记录，不改产品源码。
- 集成后核验：main 工作树干净，未覆盖用户/并行专项改动；并行 worktree `CodeLeveler-mindspace-r0`（`c78171b7` detached）保留未动；未 push/tag/release；未修改安装版或 Homebrew symlink。
- CLEANUP：PASS。fixture server PID 55434 已停止；已删除本轮 `/tmp/r1b*` 与临时 provider/HOME/Desktop 输出/PATH fixture/脚本/日志及临时 prompt 文件；`/private/tmp` 无 r1b/r1a/r1-* 残留；无 Chrome for Testing/safaridriver/fixture 进程；专项 worktree `CodeLeveler-browser-r1b` 已移除（移除前干净且已合入）；分支 `browser/r1b-zero-config-discovery` 已删除；安装版 `1.0.30 (712a3e40b852)` SHA-256 `746674...70c12` 未变。详见 `evidence/cleanup.txt`。

## 阶段最终身份

- R1-B 验收时 main HEAD：`bbe4f6938d086a21a5199a8df9bdcffe3f66ca4e`，tree `69d0488dca7124aff86e0a89b19abaf3efb6a9cc`（含产品 `0af443ad` tree `a78c4f9a47fe5e2043a37becdbf08a36494d8419` 与 R1-A 全部成果）
- 候选二进制：`1.0.30 (0af443adb498)`，SHA-256 `c796895a06b921ccd8e5f792b5123e58cdd02e4d817818cd7a8f21ce90701e30`（工作树构建产物已随 worktree 清理，未替换系统安装）
- 正式安装版本：`/opt/homebrew/bin/leveler` 仍为 `1.0.30 (712a3e40b852)`（未变）