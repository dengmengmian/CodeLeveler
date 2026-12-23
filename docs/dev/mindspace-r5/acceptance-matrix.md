# R5 需求 → 实现 → 验证矩阵

R5 功能提交：`cfee61b4f2cbeb04e231b6d9d888be8971363c1f`（Tree `e8a4cd515004340960ad249b7bd3aeba495474f7`）；候选文档提交：`05101ac1`；集成源码提交：`537f1967`（合并 main `22b5c558`）→ 最终集成 `403ba26f9030351df8e7dd444a6c75cd958242d9`（Tree `15a5ee7f7aa97bde18fa4846e3ef1564bea970ea`，合并 `origin/main` 合并提交 `3cbe7c3f`，无冲突）。最终 main 验证见 `report.md` 第 6 节与 `evidence/final-main-*` / `evidence/final-main2-*`。

| 需求 | 实现 | 验证证据 | 状态 |
| --- | --- | --- | --- |
| R4_1_INHERITANCE / BRANCH_ISOLATION | 独立 worktree 分支，不动 main 脏文件；祖先检查 | `evidence/baseline-git.txt` | PASS |
| 长期知识质量（去重/更新/冲突/人工修改/来源/遗忘） | 未重写 Organizer/Capture/Dream；新增 quality/CAS 测试 | 124 样本历史基线（R2+）；`mindspace-all-tests.log` 126 passed（含 r5_quality 2、r41_visual 5、r4_assets 17）；真实 Provider 产品/视觉复跑 | PASS（长时真实多日覆盖不足见 PARTIAL 项） |
| 多项目 + Personal Space 隔离 | 既有 Space 过滤 + 新增共享 state forget 隔离 | `r5_quality::forget_is_space_scoped...`；`search_and_index` 4；`r4_assets` 17；`app mindspace_integration` 16 | PASS |
| 资料与视觉溯源 | 沿用 R4/R4.1；备份覆盖 assets/chunks/visual rows | `r4_assets` 17；`r41_visual` 5；`real-visual.log` 3 次真实调用 model_derived/page/source | PASS |
| 1k/5k/10k 规模性能 | 新增可复现 `r5_scale` benchmark | `evidence/scale-1000.json`, `scale-5000.json`, `scale-10000.json`；全部 correctness 通过 | PASS（debug 基线；见备注） |
| Watcher/Index/Rebuild | 未改架构；新增规模 rebuild/unchanged reconcile 数据 | `mindspace_watcher` 1 PASS；`r5_scale` rebuild 1.72/9.21/3.65s；`performance.rs` 1 PASS | PASS |
| Token/成本测量 | `ModelUsageKindSummary` + `summarize_by_kind` + CLI `mindspace usage` | `usage-unit.log` PASS；`real-product.log` 真实 lane 数据；`token-and-cost-analysis.md` | TOKEN_ACCOUNTING PASS；TOKEN_COST_BASELINE PARTIAL；AGENT_VS_MEMORY_SPLIT PASS；ORGANIZER 完整重测 FAIL |
| 一致性备份 | 新增 `backup.rs`（lease + SQLite online backup + manifest） | `r5_backup` 10 tests；`mindspace_r5_commands` 4 tests；`mindspace-all-tests.log` | PASS |
| 恢复正确性/损坏/版本/磁盘/身份 | preflight/阻塞 + staging+displaced 回滚 + revbind + locks clear | `r5_backup` 10；`mindspace_r5_commands` backup/forget tests | PASS（真实 ENOSPC/断电窗口未注入） |
| Forget 与恢复安全 | tombstone 对比 + 默认阻断 + 显式覆盖 | `r5_backup::restore_blocks_or_explicitly_overrides_forget_revival`；CLI forget test；`forget_safety` 6 | PASS |
| Legacy ↔ MindSpace Cutover/Rollback | 新增 CLI `cutover preflight/apply/rollback/status` + journal，原子 config | `cutover-unit.log` 4 PASS；`mindspace_r5_commands::cutover_*` PASS；`real-product.log` rollback→apply PASS | PASS |
| 无双写/无重复 Recall/Legacy 数据保留 | 既有 exclusive route；cutover 只改开关 | `mindspace_switch` 1 PASS（22.16s）；CLI cutover 测试；真实产品未创建 legacy memory | PASS |
| 并发与故障注入 | lease/原子写/幂等/恢复测试 + 既有 SIGKILL | `mindspace-all-tests.log`；`app-regression.log`；详见 `fault-injection.md` | PASS（部分边界未注入） |
| R4/R4.1 视觉、prompt injection、权限 | 未放松；全测试/真实视觉 | `r41_visual` 5；`real-visual.log`；`security-and-permission-regression.md` | PASS（对抗真实注入样本 NOT_TESTED） |
| Desktop 真实产品验收 | 未新增 Desktop UI；环境缺 node_modules | 未执行 | BLOCKED |
| TUI 真实 PTY | 既有 `/memory` 展示 + R5 候选二进制 | `tui-r41.log` 15/15 checks PASS；`requests=2` | PASS |
| Obsidian 真实 GUI | 未执行（缺 playwright 依赖） | 仅兼容性单测 | NOT_TESTED |
| 真实 Provider 完整产品链 | DeepSeek 真实模型 + daemon + CLI + 视觉 | `real-product.log` PASS；`real-visual.log` PASS | PASS（其他 Provider/账单 NOT_TESTED） |
| 最终 main 集成与干净环境验证 | 合并最新 main 后 fast-forward；独立干净副本全新 target 验证 | `evidence/final-main-*`：clean build/workspace check/arch/clippy/mindspace 126/CLI/真实 Provider 产品/TUI PASS | PASS |

备注：debug 性能与真实单场景成本不冒充 release/长时真实用户数据；全部门禁区分范围。
