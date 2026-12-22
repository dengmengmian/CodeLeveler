# R2 本地提交、主线集成与清理

（最终集成与清理完成后在本文件与 `evidence/cleanup.txt` 追加精确 main HEAD/tree 与资源状态。）

## 分支与提交

- canonical 主仓库：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler`
- 基线：本地 main `9e44d3288656fc6f2dfc8f4922ca23e913451c9c`（tree `386cc8915458af7108935fc6671cbcec217a42b2`），含 R1-A/R1-B 全部成果。
- 专项分支：`browser/r2-universal-compatibility`
- 专项 Worktree：`/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r2`
- 产品提交序列（均基于最终产品源码）：
  - `94b5846c70c0a4679aaa3cdd126063afbd054753`（R2 主体实现，tree `eeef5f062b4a632d935b060a92c198b1826d060f`）
  - `72e4dc211995ec9e3da892a8c91074e9f9c0bf0b`（非破坏性合并 main 并行提交 `7771536f`，tree `b6b771e34268d1760ca143306c2f5e6e85ea2ab4`）
  - `4a49305a7b493a0656eae1587aa0f4ca7811cba5`（Desktop 重复添加拒绝验收脚本）
  - `d5d28b46231bc4b7d34588dd520d2b57cd8fc20b`（Unverified 能力标记 Partial + CLI 显式列出）
  - `1e746d234be89c9c84f87ac54f06822ad7977094`（发现阶段跳已知非浏览器签名校验；最终产品提交，tree `3919e5913cfc3639bdcb801fc880405850e8ecd0`）
- 候选二进制：`target/release/leveler`，`1.0.30 (1e746d234be8)`，SHA-256 `ba0d3cfa751aa3a1b887afef6eb0861110e24c8596378ac6a6502520fdef376b`，干净产品提交树构建；所有最终 Release 验收在该二进制/最终源码上执行。
- 文档/证据提交：见下方最终记录（`docs/dev/browser-capability-r2/` 文本、脱敏 JSON/日志/截图）。
- 本地 main 集成：fast-forward（不含 push/tag/release；不改写历史/不覆盖并行提交）。
- 并行专项：`CodeLeveler-mindspace-r0` worktree 保留未触碰；main 上 `7771536f` 保留。

## 清理

- 移除本轮 Worktree 与临时分支（已完全合并后）。
- 关闭并移除本轮启动的 fixture/hang HTTP 服务与本地 Provider 转发代理。
- 清理临时隔离 HOME/Provider 测试目录、Brave DMG/解压测试副本、临时 Desktop 输出和浏览器测试进程/Profile。
- 不改 `/opt/homebrew/bin/leveler`（`1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12` 保持不变）。
- 不删除用户正式浏览器/Profile/Skill/MCP；不动 CUA Driver/MuxLayer/系统默认浏览器。