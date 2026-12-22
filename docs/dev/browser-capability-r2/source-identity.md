# Source Identity

最终产品源码与二进制身份（由构建后脚本自动读取 `git rev-parse`/`shasum`/`--version` 写入 `evidence/source-identity.txt`；文档/证据提交不改变产品源码）：

| 字段 | 值 |
| --- | --- |
| canonical repository | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler` |
| common git dir | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git` |
| R2 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r2` |
| branch | `browser/r2-universal-compatibility` |
| base main commit | `9e44d3288656fc6f2dfc8f4922ca23e913451c9c` |
| base tree | `386cc8915458af7108935fc6671cbcec217a42b2` |
| R1 ancestors | `27fca3fb`（R1-A）、`d1db043a`（R1-B）、`0af443ad`（R1-B final）、`9e44d328`（R1 integration）均通过 `git merge-base --is-ancestor` |
| latest local main merged | `f1753ad0826e49b8977de5f0e07a8617963c842d`（tree `2dd85b705aa2aafcc00a34f355aa56a053fe9219`；含并行 prompt-cache 与 mindspace R0–R2+ 工作，非破坏性合并） |
| R2 main merge commit | `b2b5e3678500f612dff34a1e8f349a058cefef2e`（tree `5ee0813407d966382e7de8e6a273c8663d914ea9`） |
| final product commit | `e2b6cba175f2f0e02976cf8e2d47870b1962e43e`（tree `2b1720dfb40dfc26d2ef4ce68aaa126cb494ca93`；合并 main 后仅追加 Mindspace 格式化 + lease 测试夹具修复，未改 Browser 行为） |
| release binary | `target/release/leveler`（clean product tree build） |
| release version | `1.0.30 (e2b6cba175f2)` |
| release SHA-256 | `3acfae485ebca6f9665073966201277f8c89a5dbdb866db4786838d521ff428e` |
| release size | 93,515,440 bytes（arm64 Mach-O） |
| build command | `cargo build --release -p leveler-cli --bin leveler --locked` |
| build toolchain | `rustc 1.90.0 (1159e78c4 2025-09-14)` / `cargo 1.90.0 (840b83a10 2025-07-30)` |
| build identity time | `2026-12-22T11:28:54Z` |
| installed `/opt/homebrew/bin/leveler` | `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（未替换、未改 symlink） |

- 完整提交序列（含并行 main 提交、R2 实现 `94b5846c`、merge `72e4dc21`、Desktop 脚本 `4a49305a`、Partial 修复 `d5d28b46`、发现优化 `1e746d23`、main 合并 `b2b5e367` 与集成收口 `e2b6cba1`）见 `evidence/source-identity.txt`。
- 最终 main 仅在产品提交之后追加 `docs/dev/browser-capability-r2/` 文档与清理记录，产品源码 tree 与 `final_product_tree` 一致；最终 main HEAD/tree 见 `integration.md`。