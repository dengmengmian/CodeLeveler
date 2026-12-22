# Source Identity

最终产品源码与二进制身份（由构建后脚本 `shasum`/`git rev-parse`/`--version` 自动写入 `evidence/source-identity.txt`；文档/证据提交不改变产品源码）：

| 字段 | 值 |
| --- | --- |
| canonical repository | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler` |
| common git dir | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git` |
| R2 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r2` |
| branch | `browser/r2-universal-compatibility` |
| base main commit | `9e44d3288656fc6f2dfc8f4922ca23e913451c9c` |
| base tree | `386cc8915458af7108935fc6671cbcec217a42b2` |
| R1 ancestors | `27fca3fb`（R1-A）、`d1db043a`（R1-B）、`0af443ad`（R1-B final）、`9e44d328`（R1 integration）均通过 `git merge-base --is-ancestor` |
| parallel main commit | `7771536f`（prompt-cache breakpoints，非破坏性 merge） |
| final product commit | `1e746d234be89c9c84f87ac54f06822ad7977094` |
| final product tree | `3919e5913cfc3639bdcb801fc880405850e8ecd0` |
| release binary | `target/release/leveler`（clean tree build） |
| release version | `1.0.30 (1e746d234be8)` |
| release SHA-256 | `ba0d3cfa751aa3a1b887afef6eb0861110e24c8596378ac6a6502520fdef376b` |
| release size | 90,747,680 bytes（arm64 Mach-O） |
| build command | `cargo build --release -p leveler-cli --bin leveler --locked` |
| build toolchain | `rustc 1.90.0 (1159e78c4 2025-09-14)` / `cargo 1.90.0 (840b83a10 2025-07-30)` |
| build identity time | `2026-12-22T10:26:06Z`（最终优化提交干净构建；见 `evidence/source-identity.txt`） |
| installed `/opt/homebrew/bin/leveler` | `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（未替换、未改 symlink） |

- 完整产品提交序列（`9e44d328..final_product_commit`，含并行 `7771536f`、R2 实现 `94b5846c`、merge `72e4dc21`、Desktop 脚本 `4a49305a`、Partial 修复 `d5d28b46`、发现优化 `1e746d23`）见 `evidence/source-identity.txt`。
- 文档/证据提交与最终本地 main HEAD/tree 见 `integration.md`（最终 main 仅包含产品提交 + 文本/脱敏截图证据，产品源码与上述 tree 一致）。