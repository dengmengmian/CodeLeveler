# R5 Baseline & R0–R4.1 Inheritance

## Git 基线（R5 开工时实测）

- 仓库：`/Users/mengmian/Develop/app/CodeLeveler`，remote `https://github.com/dengmengmian/CodeLeveler.git`
- 本地 main HEAD：`a93a781a5491a2c43d3f79906c06726e255d6bde`
- main Tree：`debacc44104fc06fd4bad00fb3b6549efa59c746`
- R5 独立 worktree：`/Users/mengmian/Develop/app/CodeLeveler-mindspace-r5`，分支 `mindspace-r5`，起始 HEAD 同为 `a93a781a`（不切换、不重置、不清理 main 工作区）。
- main 工作区存在其他并行任务未提交改动（31 项，TUI/CUA/USAGE 等）；R5 全程不触碰、不暂存、不提交、不假升降这些文件。R5 所有改动仅在独立 worktree。
- 继承验证（`git merge-base --is-ancestor <commit> main`，日志 `evidence/baseline-git.txt`）：
  - R4.1 功能 `971b02c7e0e2a00956e2ca3a6e603f8ada3db65a`：ANCESTOR_OK
  - R4.1 候选 `a0b98642ffbe851b2d5c931260e5ffa14101d163`：ANCESTOR_OK
  - R4.1 集成 main `73ab658a0008be8c0fb3155e99e3ffa999362247`：ANCESTOR_OK
  - R4.1 最终文档 main `a93a781a5491a2c43d3f79906c06726e255d6bde`：ANCESTOR_OK

## 既有能力复核（R5 继承，不重建）

| 能力 | 既有实现位置 | R5 复核 |
| --- | --- | --- |
| Vault / MKP / Revision / Proposal / Commit Authority / Index | `capabilities/leveler-mindspace/src/{vault,state,proposal,reconcile,index,service}.rs` | 沿用；新增一致备份与恢复、Cutover 预检只读复用 `StateStore`/`MindSpaceService` |
| Capture / Dream / Organizer / Recall / Scheduler | `products/codeleveler/leveler-app/src/mindspace/{mod,dream,organizer,recall,watcher,observation,projection}.rs` | 未重写；R5 验证多 Space、恢复、Cutover、成本 |
| R4/R4.1 Assets / OCR / Visual | `capabilities/leveler-mindspace/src/{asset,asset_import,visual,parse}.rs`、`leveler-media`、`leveler-app/src/mindspace/visual.rs` | 沿用；备份覆盖 Asset/Source/Chunk/Visual、外部引用只记录不复制 |
| Legacy Memory | `capabilities/leveler-memory/`、`leveler-app/src/memory/` | 代码与数据保留；不迁移、不删除；由既有 exclusive route 在 `[mindspace].enabled = true` 时停止自动写入/注入 |
| Provider Usage 账本 | `runtime/leveler-runtime-storage/src/model_request_repo.rs`（`model_requests` + `ModelCallKind`） | 新增只读按 lane 聚合 `summarize_by_kind` 与 CLI `mindspace usage`；不更改既有记录语义 |
| Backend Route | `leveler-app/src/mindspace/mod.rs::{KnowledgeBackend,KnowledgeRoute}`（`disabled`/`legacy_memory`/`mindspace`） | 沿用；新增原子、可预检、可回滚的 CLI `mindspace cutover`（只切配置路由，不迁移内容） |

## 已知 R4.1 遗留与 R5 边界

- 真实 Anthropic / 其他 Provider 线路、Windows/Linux Desktop、打包安装、真实 Provider 账单逐笔对账仍为 NOT_TESTED。
- R4.1 的 `agent`/提示词、Organizer 策略与 FullAccess Shell 行为全部保持不变（本轮不降本重构、不新增 Shell 过滤/沙箱/Vault Deny Mount）。
- 长期多日真实 Dogfood 不在单次 R5 工程会话内伪造；使用可复现回放/有界运行验证，并在 Gate 中如实限定范围。
