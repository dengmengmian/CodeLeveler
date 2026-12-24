# MindSpace UI V1.1 · Focused UX Polish 报告与证据

本目录记录 MindSpace UI V1.1 三项定向 UX 改进的实现、真实 Electron 验收、回归结果、残留限制与最终主线状态：

1. **Inspector 关联信息去重**：同一关联实体只保留一个导航入口，同时完整保留不同关系类型、方向、Source 与 Space 边界。
2. **长 Diff 审核操作固定**：提案/待处理详情的审核动作固定在底部操作栏，长 Diff 可完整滚动阅读，状态机语义不变。
3. **Frontmatter 编辑体验**：CodeMirror 6 默认折叠 YAML Frontmatter 并显示只读属性摘要；可主动展开或切换完整 Markdown 源码；保存始终走完整原文与既有 Revision/CAS 权威链路，不做 YAML 重新序列化。

## 当前身份与状态

| 项目 | 值 |
| --- | --- |
| 起始本地 main | `b14512cf3b51ee2c930a67cf33eaf1065feaf37f`（Tree `404e6dc5fb2359ca362302e1acb37e540996a4f5`） |
| 开发分支 / Worktree | `mindspace-ui-v1-1` / `/Users/mengmian/Develop/app/CodeLeveler-mindspace-ui-v1-1` |
| 源码提交 | `c50c754c43e59c83b7ae97937c78c6e5a85c5f6b`（Tree `e12e30a0a5afa780c77af90ffc1bba1927766787`） |
| 实现范围 | `products/codeleveler/desktop/src/mindspace/`、`src/styles.css`、`src/main.cjs` 资源白名单、`src/vendor/codemirror6.mjs`、`scripts/`、`test/` |
| 真实 Electron（V1.1） | **PASS：68 checks / 0 failed / 0 renderer errors / 17 screenshots** |
| 真实 Electron（V1 回归） | **PASS：104 checks / 0 failed / 19 screenshots** |
| 真实 Electron（UX closure 回归） | **PASS：42 checks / 0 failed / 17 screenshots** |
| 真实 Electron（final visual 回归） | **PASS：15 checks / 0 failed / 40 screenshots** |
| Desktop unit | **457 PASS / 0 fail**（含新增 10 项 frontmatter / related 单测） |
| Desktop build / lint / typecheck | **PASS** |
| Rust check / arch gate | `cargo check --workspace --all-targets --locked` PASS；`./dev arch` PASS（50 packages / 64 rules / 0 ratchet） |
| Rust 定向回归 | `leveler-mindspace --lib` 53 PASS；`leveler-client-protocol --all-features` 177 PASS；`leveler-app --test mindspace_integration` 见 [regression.md](regression.md) |
| 本地 main 集成 | **PASS**：fast-forward `b14512cf..c50c754c`（随后 docs-only 报告提交） |
| 最终 main 复验 | **PASS**：Desktop 457 / V1.1 68 / UI V1 104 / UX closure 42 / visual 15 / cargo check / arch；二进制 `1.0.30 (c50c754c43e5)` SHA-256 `884d17f9…`；详见 [final-main-validation.md](final-main-validation.md) |
| UI V1.1 清理 | **PASS**（临时测试 HOME/profile、临时 cargo 配置、node_modules 拷贝与 worktree/分支已清理；未 Push/Tag/Release） |
| Release readiness | **NOT_GO**（见残留限制；未 Push/Tag/Release，未替换 `/opt/homebrew/bin/leveler`） |

## 文档索引

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | 最终结论、18 问回答、测试汇总、风险与发布边界 |
| [implementation-ledger.md](implementation-ledger.md) | 逐文件改动清单、责任归属与验证映射 |
| [inspector-relation-dedup.md](inspector-relation-dedup.md) | Inspector 去重规则、身份键、方向/Source/Space 语义与测试 |
| [review-sticky-actions.md](review-sticky-actions.md) | 长 Diff 固定操作栏、状态机安全、轮询/键盘/响应式验证 |
| [frontmatter-editor-experience.md](frontmatter-editor-experience.md) | Frontmatter 解析、视图模式、折叠/展开/源码、无损与 CAS 验证 |
| [design-before-after.md](design-before-after.md) | 六张必要前后对照 + 深浅色/960px 证据与数据差异说明 |
| [real-electron-acceptance.md](real-electron-acceptance.md) | 真实 Electron 环境、隔离夹具、68 项检查与响应式主题矩阵 |
| [obsidian-compatibility.md](obsidian-compatibility.md) | Obsidian 兼容文件级外部编辑/Properties 保留与 CAS；真实 Obsidian.app GUI 标记 |
| [regression.md](regression.md) | Desktop、现有 Electron 套件、Rust 与架构门禁结果 |
| [final-main-validation.md](final-main-validation.md) | 最终 main 干净源码构建身份、全部门禁与套件复验结果 |
| [acceptance-matrix.md](acceptance-matrix.md) | Final Gate 矩阵、主线集成/复验/清理状态 |
| [evidence/](evidence/) | Before/After/Real Electron/Regression 原始 JSON、日志与截图 |

## 关键约定

- 生产代码没有 Mock 数据；真实 Electron 验收使用隔离临时 `LEVELER_HOME`、临时 Vault/State/workspace/profile 与本地 `127.0.0.1` 测试 SSE Provider（无外网）。
- 所有知识写入仍通过 Runtime Typed Protocol → `Expected Hash` + `Expected Revision` → CAS → `KnowledgeCommitAuthority`；Renderer 不直接修改 Vault。
- 任何“诚实未测”项在矩阵中标记 `NOT_TESTED`，不冒充真机结论。
