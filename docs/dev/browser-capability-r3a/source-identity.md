# 源码与运行身份（R3-A）

记录时间：2026-12-22（UTC 12:25 / CST 20:25）。证据：`evidence/source-identity.txt`、`evidence/runtime-environment.txt`、`evidence/e2b6cba1..HEAD` 无浏览器/工具/应用/CLI/Desktop 源码差异。

| 项 | 实际值 |
| --- | --- |
| canonical repository | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler` |
| Git remote | `origin https://github.com/dengmengmian/CodeLeveler.git`；`gitcode https://gitcode.com/dengmengmian/CodeLeveler.git` |
| Git common directory | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler/.git` |
| 起始 HEAD / branch | `082829c7301c92ddba8ab35c9d917f91df89a027` / `main`（clean） |
| 起始 tree | `b045e6df803b8365b41470db9bc4b6792466bb3d` |
| 最新本地 main（创建时） | `082829c7301c92ddba8ab35c9d917f91df89a027`（tree 同上） |
| 专项 branch | `browser/r3a-session-profile-design` |
| 专项 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r3a` |
| base commit / tree | `082829c7301c92ddba8ab35c9d917f91df89a027` / `b045e6df803b8365b41470db9bc4b6792466bb3d` |
| R2 产品提交 ancestry | `e2b6cba175f2f0e02976cf8e2d47870b1962e43e` 是 HEAD 祖先；R1-A `27fca3fb5313`、R1-B `d1db043a` 祖先核验通过 |
| R2 产品源码差异 | `git diff --stat e2b6cba1..HEAD -- capabilities/leveler-browser domains/coding/leveler-tools/src/tools/browser.rs products/codeleveler/leveler-app products/codeleveler/leveler-cli/src/browser_cmd.rs products/codeleveler/desktop/src/renderer.mjs` 为空：本轮基于与 R2 最终产品完全相同的 Browser/Tool/App/CLI/Desktop 源码 |
| 并行专项 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-mindspace-r0`（detached `c78171b7`），未触碰 |
| 参考历史基线 | R2 报告记录最终产品 `e2b6cba1`、最终本地 main `082829c7`（tree `b045e6df...`），两者本机一致 |
| 当前安装版 | `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`（未改动） |
| 本轮测试二进制 | `target/release/leveler` `1.0.30 (082829c7301c)`，SHA-256 `fe7a9a0b431158a10116155b5871a99bf9aaad07d351279b230abbe489710b1f`，size 93,515,440 bytes |
| 构建命令 / 工具链 | `cargo build --release -p leveler-cli --bin leveler --locked`；rustc 1.90.0 / cargo 1.90.0；clean tree 构建 |
| 真实浏览器 | Chrome for Testing 159.0.8154.112（macOS arm64）。原始实验用 `/Applications/Google Chrome for Testing.app`；生产自动发现路径为 dogfood 副本（同版本，P06 `ps` 观测）；Safari 未动 |
| 真实 Provider | `taotoken/glm-5.3-taotoken`；隔离 `LEVELER_HOME/config.toml` 仅用 `api_key_env = "TAOTOKEN_API_KEY"`（不记录值） |
| R3 实现状态 | **NOT_STARTED**（本轮仅审计、实验、设计；未修改正式生产源码；临时 `tests/r3a_probe.rs` 在提交前删除） |

## 文档要求的存在性核对

- `AGENTS.md`、`docs/ARCHITECTURE.md`、`docs/ARCHITECTURE.zh-CN.md`、`docs/AGENT_EXTENSIBILITY.zh-CN.md`、`.leveler/architecture-boundaries.json` 已读。
- `lessons.md`（仓库根）不存在。
- 任务列出的 `docs/PRODUCT_PRINCIPLES.zh-CN.md` 与 `docs/RELEASE_POLICY.zh-CN.md` 在当前仓库不存在；实际对应权威文档为 `docs/PRODUCT_QUALITY.zh-CN.md` 与 `docs/RELEASE.zh-CN.md`（已读）。
- 历史专项 `docs/dev/browser-capability-r0/r1a/r1b/r2/` 已读取；实际生产源码与上述 `e2b6cba1` 一致。