# 源码与运行身份（R3-B0）

| 项 | 实际值 |
| --- | --- |
| canonical repository | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler` |
| Git remote | `origin https://github.com/dengmengmian/CodeLeveler.git`；`gitcode https://gitcode.com/dengmengmian/CodeLeveler.git` |
| Git common directory | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git` |
| 起始 HEAD / main | `96e340fe6813ccb5efe295f081d69ec90cbd2ea2`（clean） |
| 起始 tree | `05faf4d6b3db9820f56a4eea325030eb9cfe46a2` |
| 专项 branch | `browser/r3b0-reliability-continuity`（已完全合入 main 后删除） |
| 专项 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r3b0`（已合并后移除） |
| base commit / tree | `96e340fe...` / `05faf4d6...`（从最新本地 main 创建；未覆盖同名分支） |
| 创建时间 | 2026-12-22 21:07:21 +0800（branch reflog：Created from main） |
| R2 产品 ancestry | `e2b6cba175f2f0e02976cf8e2d47870b1962e43e` 是 HEAD 祖先（`git merge-base --is-ancestor` 通过） |
| R3-A ancestry | 设计提交 `4b33a379540cbb62d1717a586fe1dd52b954b8e3` 与集成 `96e340fe...` 是 HEAD 祖先 |
| 并行专项 | `CodeLeveler-mindspace-r0` worktree（detached `c78171b7`）始终未触碰 |
| 当前安装版 | `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（全过程未修改/替换） |
| 真实浏览器 | Chrome for Testing 159.0.8154.112（macOS arm64，`/Applications/Google Chrome for Testing.app`）；Safari 未触碰；本机无 Brave/Edge/Google Chrome 产品 |
| 真实 Provider | `taotoken/glm-5.3-taotoken`（隔离 `LEVELER_HOME/config.toml` 仅 `api_key_env = "TAOTOKEN_API_KEY"`，不记录/输出值；`evidence/provider-config-template.toml`） |
| Rust toolchain | `rust-toolchain.toml` 1.90.0（rustfmt/clippy） |
| R3-B0 产品/测试提交 | `82c2cb2d`（Browser 关闭/window.open/归属/snapshot generation/Profile 锁/能力事实）；`0ab6f51d`（Session 激活持久化 + Server 共享能力投射）；`65a960d3`（真实浏览器性能探针与 blocked popup 覆盖）；`f47a0dbc`（snapshot prepare/commit 两阶段 DOM 提交） |
| 初始文档/证据提交 | `d4dae8e68e5e96fd2d0000a5773a17e68d41d8d9`（tree `d51c66682e97a0592976fb629a61716c528ef139`） |
| 最终文档/证据提交 | `e1b05830bc53ab222da14be3754786b699231d45`（tree `4ffeafef36020613ece74a594a254519fb37c04f`）；其后清理验证 docs-only 提交为最终 main HEAD（见 integration.md） |
| 最终清洁候选构建 | 从干净源码 `d4dae8e6` 执行 `cargo build --release -p leveler-cli --bin leveler --locked`：`1.0.30 (d4dae8e68e5e)`，SHA-256 `cb706bbf07816fbefe9ed21f6b096a3ecb4fee17582ef3d673c5bb7ebe2d3626`，size 93632224（见 final-gates.md） |
| 安装版核对（最终） | `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，未替换 |

## 文档存在性核对

- `AGENTS.md`、`docs/ARCHITECTURE.md`、`docs/ARCHITECTURE.zh-CN.md`、`docs/AGENT_EXTENSIBILITY.zh-CN.md`、`.leveler/architecture-boundaries.json`、`.leveler/config.yaml` 已读；`lessons.md` 根不存在。
- 任务提及的 `docs/PRODUCT_PRINCIPLES.zh-CN.md` 与 `docs/RELEASE_POLICY.zh-CN.md` 不在本仓库；权威对应为 `docs/PRODUCT_QUALITY.zh-CN.md` 与 `docs/RELEASE.zh-CN.md`（沿用 R3-A 核对）。
- R3-A 文档 `docs/dev/browser-capability-r3a/` 全部指定文件已读（README/current-architecture/ownership/session-lifecycle/profile-lifecycle/tab-ref-generation/session-resume/browser-recovery/side-effect-integrity/implementation-roadmap/issues/experiments/final-gates/evidence）；R0–R2 历史按需参考。
