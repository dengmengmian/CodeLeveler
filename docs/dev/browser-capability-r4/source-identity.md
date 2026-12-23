# 源码与候选身份

## 1. 基线与历史血缘

| 项 | 值 |
| --- | --- |
| 期望仓库 | `https://github.com/dengmengmian/CodeLeveler.git` |
| R4 基线（本地 main） | `4ebac42f40b208ba6ba5cd83268ef9a0424a6830`，tree `2e5d52ad8ff510c607cbbbe5500af37663a03d81`（R3 最终 main / 含 R3 报告提交） |
| R3 产品提交 | `4f190e137acaae76550cbbad50d134e9fb16ee04`，tree `95dda44e4e20e394cc5eb52f60a930dd2ff9aa61`（is-ancestor of R4 baseline: YES） |
| R3-B0 基线 | `d4dae8e6…`（is-ancestor: YES） |
| R2 基线 | `e2b6cba1…`（is-ancestor: YES） |
| R4 分支 | `browser/r4-final-qualification` |
| R4 worktree | `<WORKTREE>`（创建于 2026-12-23T00:33:10Z；基线 `4ebac42f…`） |
| 并行工作 | 主仓 `<MAIN>` 开发期保持未改；MindSpace worktree `CodeLeveler-mindspace-r0` HEAD `c78171b74cdbe4b3860285ee9cf25080f61e2991` 未触碰；MuxLayer 仓库未改 |

## 2. 最终候选提交

| 顺序 | 提交 | 内容 |
| --- | --- | --- |
| 1 | `a2b00cc9` | `browser: avoid redundant discovery scans`（`Browser::set_configuration` 同配置不重扫；CLI/Desktop 单次扫描；`r4_discovery_breakdown` 基准） |
| 2 | `9f16aacc` | `tools: clarify browser environment parameter scope`（仅工具描述，不弱化 schema；新增确定性测试先红后绿） |
| 3 | `4454c47a` | `docs: reserve R4 browser qualification evidence paths`（`.gitignore` 显式 allowlist） |
| 4 | `cffadb9d` | `browser: add finite real-browser soak acceptance`（初始 soak harness） |
| 5 | `2a7f2dee` | `scripts: add R4 browser qualification harness` |
| 6 | `f22eacfc` | `cli: satisfy clippy in desktop browser refresh`（collapsible-if，行为等价；最终门禁重建） |
| 7 | `f564963b` | `browser: strengthen R4 qualification harness and tests`（soak 生命周期/资源测试/Desktop 脚本/脚本修复；不改变 production Browser/CLI 语义） |

最终产品/候选提交：`f564963bb2634df8ec76adcce792af4b0e933ced`，tree `94463aa1b5d57cd3b45985b2b1c2b3f68ed0fa25`。相对 `2a7f2dee` 的唯一 production 变更是 `products/codeleveler/leveler-cli/src/desktop_browser.rs` 的 collapsible-if 语法整理（编译语义等价）。

## 3. 最终二进制

| 项 | 值 |
| --- | --- |
| 路径 | `target/release/leveler` |
| 版本 | `1.0.30 (f564963bb263)`（build check: 无 `-dirty`/`UNTRUSTED`） |
| SHA-256 | `82c71f578d53bb558411a69d1a540b0673f48f57fe14379f5eb412008c60255f` |
| 大小 | 108,839,464 bytes |
| 构建命令 | `CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_DEBUG=0 cargo build -p leveler-cli --bin leveler --release --locked` |
| 构建时工作区 | 干净（docs/evidence 目录临时移出，确保无未跟踪产品源影响）；日志 `evidence/final-gates/release-build.log` |
| 验证一致性 | 本文档所列所有真实 Provider/业务/多 Agent/Server/TUI/CLI/Desktop/Brave/性能/资源证据的 `binary.version/sha256` 均为 `f564963bb263` / `82c71f…`（见各 evidence JSON） |

## 4. 证据与源码关系

- 真实 Rust 浏览器套件（acceptance/r3b0/r3b/multi/r3c/r3d/side-effect/Brave r2_real_browser）在提交 `2a7f2dee` 源码上运行；从 `2a7f2dee` 到最终 `f564963b`，`capabilities/leveler-browser/` 与 `domains/coding/leveler-tools/src/tools/browser.rs` 无任何变更（git diff 为空），仅 CLI 语法整理与测试/脚本更新。最终门禁的 workspace tests/clippy/check/fmt/arch 在最终提交上重新执行。
- Soak harness 运行的最后构建来自生命周期修复后的 `r4_soak.rs`（构建于 clippy lint 仅语法整理之前；其链接的 production `leveler-browser` 代码与最终提交逐字节一致）。记录其自身 SHA-256；不把它冒充为 CLI 产品二进制。
- 后续 docs/evidence/scripts 提交不改动 production 路径；在 [integration-and-cleanup.md](integration-and-cleanup.md) 以 `git diff --stat <candidate>..main -- capabilities domains runtime products` 证明。
- 安装版验证：`/opt/homebrew/bin/leveler --version` 仍 `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`；未替换 Homebrew symlink，未 `cargo install` 新副本。

## 5. 环境、工具链与并行状态（最终记录）

| 项 | 值 |
| --- | --- |
| 仓库 canonical path / worktree | `<WORKTREE>`（R4）；主仓 `<MAIN>`；common dir `<MAIN>/.git` |
| Git remotes | `origin https://github.com/dengmengmian/CodeLeveler.git`；`gitcode https://gitcode.com/dengmengmian/CodeLeveler.git`（本轮未 push/tag/release） |
| 当前 HEAD / tree / branch | 最终候选提交 `f564963b…` / tree `94463aa1…`；分支 `browser/r4-final-qualification`（集成前）→ 本地 main 集成提交 `0bda8241…` / tree `ad130809…`，随后本地分支删除；最终 docs-only 清理记录为当前 HEAD（production tree 不变） |
| 现有 worktrees | 主仓 `main` 4ebac42f；R4 worktree；MindSpace worktree `c78171b7`（未触碰） |
| Rust 工具链 | `rustc 1.90.0 (1159e78c4 2025-09-14)` / `cargo 1.90.0 (840b83a10 2025-07-30)`，`rustup` active `1.90.0-aarch64-apple-darwin`（由仓库 `rust-toolchain.toml` 固定） |
| Desktop runtime | Node `v25.2.1` / npm `11.6.2` / Electron `44.5.1`（`products/codeleveler/desktop` 本地安装；无全局安装改动） |
| 平台 | macOS（Darwin）`27.2.1` arm64，本机 |
| 可用真实浏览器 | 系统 CFT `159.0.8154.112`（`/Applications/Google Chrome for Testing.app`）；Safari `27.2`（opt-in 未开启 Remote Automation，未测）；另发现用户目录 CFT 等候选；官方便携 Brave 仅隔离临时副本（验证后清理，未系统安装）；Edge/Firefox 未安装（Firefox 发现路径测试使用既有路径，产品明确 Unsupported） |
| Provider | 本地已配置真实 GLM（主）与 DeepSeek（次）；凭据仅由用户本地环境/配置提供，未写入仓库/证据/日志、未输出；不以 Mock 充当真实 Provider |
| 安装版 | `/opt/homebrew/bin/leveler`：`1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，89,982,224 bytes（未变化） |
