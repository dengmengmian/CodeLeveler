# R2 本地提交、主线集成与清理

（最终集成与清理完成后在本文件与 `evidence/cleanup.txt` 追加精确 main HEAD/tree 与资源状态。）

## 分支与提交

- canonical 主仓库：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler`
- 起始基线：`9e44d3288656fc6f2dfc8f4922ca23e913451c9c`（tree `386cc8915458af7108935fc6671cbcec217a42b2`），含 R1-A/R1-B 全部成果。
- 集成时最新本地 main：`f1753ad0826e49b8977de5f0e07a8617963c842d`（tree `2dd85b705aa2aafcc00a34f355aa56a053fe9219`），含并行 prompt-cache 提交 `f1753ad0` 与 Mindspace R0–R2+ 全部成果；合并前主仓库 clean。
- 专项分支：`browser/r2-universal-compatibility`
- 专项 Worktree：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r2`
- 产品提交序列：
  - `94b5846c70c0a4679aaa3cdd126063afbd054753`（R2 主体实现，tree `eeef5f062b4a632d935b060a92c198b1826d060f`）
  - `72e4dc211995ec9e3da892a8c91074e9f9c0bf0b`（早期合并 main 旧提交 `7771536f`；内容为同一 prompt-cache 补丁；保留不重写）
  - `4a49305a7b493a0656eae1587aa0f4ca7811cba5`（Desktop 重复添加拒绝验收脚本）
  - `d5d28b46231bc4b7d34588dd520d2b57cd8fc20b`（Unverified 能力标记 Partial + CLI 显式列出）
  - `1e746d234be89c9c84f87ac54f06822ad7977094`（发现阶段跳已知非浏览器签名校验）
  - `25bd78968bfa6414e8c84a88f5128d0781ed3ce1`（首批 R2 文档/脱敏证据）
  - `b2b5e3678500f612dff34a1e8f349a058cefef2e`（合并最新 main `f1753ad0`；唯一冲突 `leveler-cli/Cargo.toml` 同时保留 `leveler-browser` 与 `leveler-mindspace`；tree `5ee0813407d966382e7de8e6a273c8663d914ea9`）
  - `e2b6cba175f2f0e02976cf8e2d47870b1962e43e`（集成收口：对合并带来的 2 个 Mindspace 文件做 rustfmt，并将 Mindspace scope-lease 测试的 owner 从不存在 PID 改为当前存活进程；不改 Browser/Mindspace 产品逻辑；最终产品提交，tree `2b1720dfb40dfc26d2ef4ce68aaa126cb494ca93`）
- 候选二进制：`target/release/leveler`，`1.0.30 (e2b6cba175f2)`，SHA-256 `3acfae485ebca6f9665073966201277f8c89a5dbdb866db4786838d521ff428e`，干净产品提交树构建；所有最终 Release 验收（CLI/Provider/Desktop/性能）与源码级真实浏览器验收在该最终统一候选上重跑。
- 文档/证据提交：见下方最终记录（`docs/dev/browser-capability-r2/` 文本、脱敏 JSON/日志/截图）。
- 本地 main 集成：fast-forward 到最终分支（不含 push/tag/release；不改写历史/不覆盖并行提交）。
- 并行专项：`CodeLeveler-mindspace-r0` worktree 保留未触碰；main 上 `f1753ad0` 及 Mindspace 提交、`7771536f` 均保留。

## 清理

- 移除本轮 Worktree 与临时分支（已完全合并后）。
- 关闭并移除本轮启动的 fixture/hang HTTP 服务与本地 Provider 转发代理。
- 清理临时隔离 HOME/Provider 测试目录、Brave DMG/解压测试副本、临时 Desktop 输出和浏览器测试进程/Profile。
- 不改 `/opt/homebrew/bin/leveler`（`1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12` 保持不变）。
- 不删除用户正式浏览器/Profile/Skill/MCP；不动 CUA Driver/MuxLayer/系统默认浏览器。

## 最终记录

- LOCAL_COMMIT：PASS（产品实现 `94b5846c`、merge `72e4dc21`/`b2b5e367`、Desktop 脚本 `4a49305a`、Partial 分类 `d5d28b46`、发现优化 `1e746d23`、集成收口 `e2b6cba1`；文档/证据 `25bd7896`/`02e31b59` + 本清理记录 docs-only commit）
- LOCAL_MAIN_INTEGRATION：PASS。`git merge --ff-only browser/r2-universal-compatibility` 将本地 main 从 `f1753ad0` 快进到 `02e31b596df55694add1a179a0040d52900b77e4`（tree `a1223f70964041c33ebec4b54582b4eef0ada315`）；`git merge-base --is-ancestor` 核验 R1 产品 `27fca3fb`/`d1db043a`/`0af443ad`/`9e44d328`、并行 main `f1753ad0`/`7771536f`、R2 产品 `94b5846c`/`d5d28b46`/`1e746d23`/`b2b5e367`/`e2b6cba1`、文档 `25bd7896`/`02e31b59` 均为 HEAD 祖先。`git diff --stat e2b6cba1 02e31b59 -- . ':!docs/dev'` 为空：main 产品源码与候选构建提交一致；此后仅追加本目录脱敏文本/清理记录，不改产品源码。
- 集成后核验：main 产品源码与 release 候选 `1.0.30 (e2b6cba175f2)`（SHA-256 `3acfae485ebca6f9665073966201277f8c89a5dbdb866db4786838d521ff428e`）一致，无需重验产品代码；main 工作树干净；未覆盖并行 Mindspace 提交或 R1 成果；并行 worktree `CodeLeveler-mindspace-r0`（`c78171b7` detached）保留未动；未 push/tag/release；未修改安装版或 Homebrew symlink。
- CLEANUP：PASS。fixture/hang/provider forwarder 三个自有服务 PID 53086/19466/9608 已确认并停止；`/tmp/r2-*` 69 项已删除；无测试浏览器进程残留；既有 ego lite 10 进程未触碰；专项 worktree `CodeLeveler-browser-r2` 与临时分支 `browser/r2-universal-compatibility` 已移除（移除前干净、已完全合并）；`git worktree list` 仅剩 main 与并行 Mindspace worktree；证据见 `evidence/cleanup.txt`。
- 清理后清理记录以 docs-only commit 追加于 main 顶部；最终 main HEAD/tree 以 `git rev-parse HEAD` 与 `HEAD^{tree}` 为准（产品源码仍与 `e2b6cba1` tree `2b1720dfb40dfc26d2ef4ce68aaa126cb494ca93` 一致）。