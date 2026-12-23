# Acceptance Matrix（R5.1）

| ID | Phase / 能力 | 状态 | 证据 | 说明 |
| --- | --- | --- | --- | --- |
| 0 | 基线审计与环境恢复 | **PASS** | baseline-audit.md, environment-readiness.md, evidence/desktop-r3, desktop-r4, desktop-r41 | R3/R4/R4.1 初始真实 Desktop 基线；本机依赖恢复 |
| 1 | Desktop 产品化（Backup/Restore/Cutover/Usage/响应式/主题） | **PASS** | desktop-product-validation.md, desktop-ui-evidence.md, evidence/desktop-real/, test-mindspace-r51-maintenance.log, desktop-unit-final.log | 真实 Electron+DeepSeek 最终 post-merge 复跑 passed=true；20 张截图；20 个安全/单元/IPC 测试通过 |
| 2 | Organizer Token 成本测量/归因/优化/A-B/质量回归 | **PASS** | organizer-cost-baseline.md, organizer-cost-attribution.md, organizer-optimization.md, organizer-ab-results.md, knowledge-quality-regression.md, evidence/organizer/ | 3 轮基线与 3 轮优化真实 A/B；中位 total −30.94%、Fresh −67.05%、质量 97.6%（≥96）、安全 100%；失败迭代与单次 Provider 传输错误保留 |
| 3 | 全任务生命周期 Token A/B（真实 Provider） | **PARTIAL** | lifecycle-token-ab.md, evidence/lifecycle/lifecycle-ab.json | 已执行 3 模式×7 真实任务（Disabled/Legacy/MindSpace），召回/编码全对对照；完整 100 对话/10 编码任务矩阵 NOT_RUN；MindSpace vs Legacy total −18.63%、Fresh −34.17%；暴露并修复中文自然语言 recall fallback 缺陷 |
| 4 | 真实 Obsidian 双向兼容 | **PASS** | obsidian-validation.md, evidence/obsidian/r51-obsidian-evidence.json, obsidian-validation-final.log | 真实 Obsidian 1.9.12 隔离 profile/vault；26/26 检查 PASS；post-merge 复跑 EXIT 0 |
| 5 | Release 规模/性能（1k/5k/10k + 20k Stress） | **PASS_WITH_LIMITS** | release-scale-benchmark.md, evidence/scale/scale-*.json | 1k/5k/10k Release 默认 PASS；20k 默认档明确 truncated guard（file limit 10000）；20k raised cap=25000 基准 PASS；产品未暴露扫描上限配置 |
| 6 | 24h 稳定性 + 3 自然日 Dogfood | **DEFERRED** | long-running-stability.md, real-dogfood-report.md, scripts/r51_runtime_soak.py | 用户明确指示放到最后并暂缓；脚本已准备但未执行，非 PASS |
| 7 | 安全/隐私/权限/Cutover/故障恢复回归 | **PASS_WITH_LIMITS** | security-and-permission-regression.md, fault-injection.md, memory-cutover-validation.md, evidence/desktop-real/, test-leveler-mindspace.log, test-cli-final.log | Space 隔离/Forget/CAS/路径/secret/Backup/Restore/Cutover/SIGKILL 等测试与真实闭环通过；未做真实恶意 Prompt Injection/OCR 在线对抗、ENOSPC/断电注入 |
| 8 | 全量工程回归门禁 | **PARTIAL** | full-regression-report.md, evidence/clippy-post-merge.log, workspace-check-post-merge.log, arch-gate-final.log, schema-check.log, test-*.log | workspace all-features check、clippy affected 0 warnings、arch、schema、受影响测试/TUI 3225/CLI 15/Desktop 422 均 PASS；全局 fmt 因 4 个基线未改文件 FAIL；未跑 workspace 全量 test 与 Release 实验室 |
| 9 | 本地候选、main 集成与清理 | **PARTIAL** | integration-and-cleanup.md, candidate-manifest.json, EVIDENCE_MANIFEST.md | branch commit b625916b + 候选产物哈希/清理完成；main 有并行未提交 TUI 修改与运行中 daemon，按保留约束未合入 → COMMITTED / NOT INTEGRATED |
| D1 | Desktop 首次无 CLI 初始化 | **NOT_IMPLEMENTED** | remaining-gaps.md | 首次 mindspace init/[mindspace] 路径配置仍由 CLI/TOML 完成 |
| D2 | 完整 100 对话/10 编码任务 A/B 矩阵 | **NOT_RUN** | remaining-gaps.md, lifecycle-token-ab.md | 仅 7 任务/模式真实烟雾级 A/B |
| D3 | 跨语言语义召回 | **NOT_IMPLEMENTED** | remaining-gaps.md | recall 为词法 FTS + 同语言 fallback；不承诺中英文跨语言语义检索 |
| D4 | Windows/Linux/跨平台与发布资质 | **NOT_RUN** | remaining-gaps.md | 仅 macOS arm64 本地 V1；未 push/tag/release/install |

## 状态分类口径

- **PASS**：有真实可复现证据证明验收目标成立。
- **PASS_WITH_LIMITS**：核心目标成立，但存在已披露边界/未覆盖项（见对应报告与 `remaining-gaps.md`）。
- **PARTIAL**：部分执行/部分范围，未伪装为完成。
- **DEFERRED / NOT_RUN / NOT_IMPLEMENTED**：未验证/未实现，不计入成功。
