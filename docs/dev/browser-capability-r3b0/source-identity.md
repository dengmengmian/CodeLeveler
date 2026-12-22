# 源码与运行身份（R3-B0）

| 项 | 实际值 |
| --- | --- |
| canonical repository | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler` |
| Git remote | `origin https://github.com/dengmengmian/CodeLeveler.git`；`gitcode https://gitcode.com/dengmengmian/CodeLeveler.git` |
| Git common directory | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git` |
| 起始 HEAD / main | `96e340fe6813ccb5efe295f081d69ec90cbd2ea2`（clean） |
| 起始 tree | `05faf4d6b3db9820f56a4eea325030eb9cfe46a2` |
| 专项 branch | `browser/r3b0-reliability-continuity` |
| 专项 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r3b0` |
| base commit / tree | `96e340fe...` / `05faf4d6...`（从最新本地 main 创建；未覆盖同名分支） |
| 创建时间 | 2026-12-22 21:07:21 +0800（branch reflog：Created from main） |
| R2 产品 ancestry | `e2b6cba175f2f0e02976cf8e2d47870b1962e43e` 是 HEAD 祖先（`git merge-base --is-ancestor` 通过） |
| R3-A ancestry | 设计提交 `4b33a379540cbb62d1717a586fe1dd52b954b8e3` 与集成 `96e340fe...` 是 HEAD 祖先 |
| 并行专项 | `CodeLeveler-mindspace-r0` worktree（detached `c78171b7`）始终未触碰 |
| 当前安装版 | `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（全过程未修改/替换） |
| 真实浏览器 | Chrome for Testing 159.0.8154.112（macOS arm64，`/Applications/Google Chrome for Testing.app`）；Safari 未触碰；本机无 Brave/Edge/Google Chrome 产品 |
| 真实 Provider | `taotoken/glm-5.3-taotoken`（隔离 `LEVELER_HOME/config.toml` 仅 `api_key_env = "TAOTOKEN_API_KEY"`，不记录/输出值；`evidence/provider-config-template.toml`） |
| Rust toolchain | `rust-toolchain.toml` 1.90.0（rustfmt/clippy） |
| R3-B0 产品提交 | `82c2cb2dd82a484c68b03606925220978144cbd9`（Browser + 能力事实修复）见 integration.md |
| 测试/探针提交 | `65a960d3`（perf/blocked probe）；文档提交见 integration.md |
| 最终清洁候选构建 | `FINAL_BUILD_PENDING`（见 final-gates.md / integration.md 最终更新） |

## 文档存在性核对

- `AGENTS.md`、`docs/ARCHITECTURE.md`、`docs/ARCHITECTURE.zh-CN.md`、`docs/AGENT_EXTENSIBILITY.zh-CN.md`、`.leveler/architecture-boundaries.json`、`.leveler/config.yaml` 已读；`lessons.md` 根不存在。
- 任务提及的 `docs/PRODUCT_PRINCIPLES.zh-CN.md` 与 `docs/RELEASE_POLICY.zh-CN.md` 不在本仓库；权威对应为 `docs/PRODUCT_QUALITY.zh-CN.md` 与 `docs/RELEASE.zh-CN.md`（沿用 R3-A 核对）。
- R3-A 文档 `docs/dev/browser-capability-r3a/` 全部指定文件已读（README/current-architecture/ownership/session-lifecycle/profile-lifecycle/tab-ref-generation/session-resume/browser-recovery/side-effect-integrity/implementation-roadmap/issues/experiments/final-gates/evidence）；R0–R2 历史按需参考。
