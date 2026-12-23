# Acceptance Plan（R5.1）

目标：在 `mindspace-r5-1` 隔离 worktree 上完成 R5.1 本地 V1 产品收口；正式集成仅到本地 main；不 push/tag/release/替换安装。Phase 6 长时项按用户要求暂缓到最后阶段。

| Phase | 工作项 | 验证方法/证据 | 当前状态（收尾时更新） |
| --- | --- | --- | --- |
| 0 | 基线审计与环境恢复 | R3/R4/R4.1 真实 Desktop 基线；Obsidian 真实 GUI；`baseline-audit.md`/`environment-readiness.md` | **PASS** |
| 1 | Desktop 产品化（Backup/Cutover/Usage/切换/响应式/主题） | `mindspace_r51_maintenance` 集成测试；`r51-mindspace-desktop.mjs` 真实 Electron+Provider；截图与溢出断言 | **PASS**（最终 post-merge 复跑 passed=true；20 截图） |
| 2 | Organizer 成本基线/归因/优化/A-B/质量回归 | 124 样本 3 轮基线 + 3 轮候选；cached/fresh 插桩；确定性 gates | **PASS**（总 Token −30.94%，Fresh −67.05%，质量 97.6%，安全 100%） |
| 3 | 全任务生命周期 Token A/B | 3 模式 × 7 任务真实 Provider 可执行测试（legacy/mindspace/disabled）；报告不足样本 | **PARTIAL / PASS(7任务)**：3×7 全完成，Legacy/MindSpace 4/4，Disabled 0/2；完整 100/10 NOT_RUN；发现并修复中文 recall fallback |
| 4 | Obsidian 真实兼容性 | `r51-obsidian-validation.mjs` 26 项检查 + 截图 | **PASS** 26/26（最终 post-merge 复跑） |
| 5 | Release 规模/性能 | Release 1k/5k/10k/20k 基准；Search/Recall/Graph/reconcile/backup；资源 | **PASS_WITH_LIMITS**：1k/5k/10k 默认 PASS；20k 默认 10k 截断保护；20k raised cap=25000 PASS |
| 6 | 24h 稳定性 + 3 日 Dogfood | `scripts/r51_runtime_soak.py`；多项目/多日真实任务 | **DEFERRED / NOT_RUN**（用户明确要求暂缓；脚本已准备） |
| 7 | 安全/隐私/Cutover 回归 | MindSpace 全测试 + 安全/权限专项 + 真实 cutover/rollback 闭环 | **PASS_WITH_LIMITS**（126+39+15+422 测试、真实闭环、SIGKILL；恶意在线对抗/ENOSPC 未做） |
| 8 | 全量工程回归 | fmt/check/clippy/tests/schema/arch/Desktop/TUI/CLI/provider | **PARTIAL**：check/clippy/arch/schema/选定测试/TUI/CLI/Desktop PASS；全局 fmt 4 基线文件 FAIL；workspace 全量 test 与 Release 实验室未跑 |
| 9 | 最终 main 集成/候选/清理 | 干净候选构建、真实 Desktop/Provider/Obsidian/规模复跑、文档/清单、清理 | **PARTIAL**：分支已提交/候选哈希/清理完成；main 有并行未提交 TUI 改动 → **COMMITTED / NOT INTEGRATED** |

## 验证原则

- 只认可复现的运行证据；不把历史 PASS 当当前 PASS。
- 每个 Gate 区分 PASS / FAIL / PARTIAL / BLOCKED / NOT_RUN；无法验证的项目不包装成成功。
- 真实 Provider/Obsidian/Desktop 使用隔离 HOME/Vault/workspace；不操作用户正式数据；不打印 key。
- 不修改评分口径；优化失败样本与模型波动保留在报告与日志。
