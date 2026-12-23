# MindSpace R4.1 · Model-Native Vision & OCR — 最终交付报告

## 结论

R4.1 已在专项分支完成实现、真实视觉模型评测、真实 Desktop/TUI 验证与候选全量回归；真实模型能够完成中文/英文文字、表格、统计图、流程图、软件 UI、技术架构图、扫描多页 PDF 与图文混合 PDF 的 OCR/理解，并把结果以 `model_derived` 证据写入单一 Search / Recall / Organizer / Forget 路径。模型视觉不可用与未授权场景全部 Fail Closed。真实 Electron E2E（含“以笔记确认/修正”、Revision、CAS 过期 hash 拒绝）与本提交真实 Runtime SIGKILL 恢复均通过。

- Worktree：`<worktree>`（报告脱敏）
- Branch：`mindspace-r4-1-model-vision`
- 基线 main：`2643890252cbdbce3edd51b0ff2ebbcd4c728a77`（R4 final）
- 候选源码提交：`971b02c7e0e2a00956e2ca3a6e603f8ada3db65a`；Tree `700e3bc394f101103a6a4cddb29ed017ffde94fd`
- 候选干净构建：`cargo clean` 后 `cargo build -p leveler-cli --locked` PASS（日志 `evidence/candidate-clean-build.log`）；候选二进制 SHA-256 `abc6e7defcdf69c5565a702c6805007700ac6771563d75e2e29d85c599bd6ada`（`leveler --version` = `1.0.30 (971b02c7e0e2)`）
- 候选之后仅追加文档/证据提交（不改变源码与二进制）；最终 main Commit/Tree/二进制 SHA-256/最终复验与清理见本文件末尾“集成与最终 main”段（合入后更新）。

## 候选验证（真实结果）

| 验证 | 结果 | 证据 |
| --- | --- | --- |
| 干净构建（已提交源码） | PASS | `evidence/candidate-clean-build.log` |
| 核心 crates：mindspace / media / memory / model / protocol / provider / runtime-storage | PASS（含 r41_visual 5、media 26 incl pdf_render 5、memory 250+1 等） | `evidence/candidate-validation-core.log` |
| App lib | PASS（804 passed, 4 ignored） | `evidence/candidate-validation-app-lib.log` |
| App MindSpace/Memory/R4 integration 11 targets | PASS（含 mindspace_integration 16、assets 4、visual 7、memory_integration 28 等） | `evidence/candidate-validation-app-integration.log` |
| CLI / TUI / Agent / Protocol | PASS（CLI 6/2/4/2/1；TUI 1981 passed/23 ignored；agent 783；protocol 167+schema 3） | `evidence/candidate-validation-cli-tui-agent-protocol.log` |
| Workspace check | PASS | `evidence/candidate-workspace-check.log` |
| `./dev arch` | PASS（50 packages, 64 rules, 0 ratchet） | `evidence/candidate-arch.log` |
| Clippy 受影响 8 crates `-D warnings` | PASS（基线 R4 `interactive.rs:12304` 已证并修复） | `evidence/clippy-baseline-r4.log`、`evidence/candidate-clippy.log` |
| 真实 Provider 测试 | PASS（3 次真实调用，图片/扫描 PDF/理解） | `evidence/candidate-real-provider.log` |
| 真实 10 类样本评测 | PASS（全部内容检查；11 次调用） | `evidence/candidate-visual-eval.log`、`evidence/visual-eval/` |
| 真实 Electron R4.1 E2E | PASS（含笔记确认/Revision/CAS/原件不变/legacy 0/reload） | `evidence/candidate-desktop-real-run.log`、`evidence/desktop-real/` |
| 真实 TUI PTY | PASS（`passed=true`, requests=2） | `evidence/candidate-tui-pty.log` |
| R3 Desktop fixture 回归 | PASS（`passed=true`，含 note/revision/restore/conflict/search/graph/remember） | `evidence/candidate-r3-desktop.log`、`evidence/r3-desktop-regression/` |
| Desktop static/policy/node tests | PASS（421 tests） | `evidence/candidate-desktop-tests.log` |
| 真实 Runtime SIGKILL / 恢复 / 在途 Forget | PASS | `cargo test -p leveler-cli --test mindspace_visual_runtime_kill`（候选集成日志） |

## Gate 状态（候选）

```text
R4_INHERITANCE              = PASS
BRANCH_ISOLATION            = PASS
PROVIDER_VISION_CAPABILITY  = PASS
MULTIMODAL_TRANSPORT        = PASS
VISION_FAIL_CLOSED          = PASS
REAL_VISION_PROVIDER        = PASS
IMAGE_OCR                   = PASS
IMAGE_UNDERSTANDING         = PASS
CHART_AND_SCREENSHOT        = PASS
SCANNED_PDF_OCR             = PASS
MIXED_PDF_HANDLING          = PASS
PDF_PAGE_GROUNDING          = PASS
SOURCE_LINEAGE              = PASS
MODEL_DERIVED_LABELING      = PASS
HALLUCINATED_EVIDENCE_GATE  = PASS
VISION_JOB_RECOVERY         = PASS
VISION_CANCELLATION         = PASS
VISION_DEDUPLICATION        = PASS
CONSENT_AND_PRIVACY         = PASS
SPACE_PERMISSION_ISOLATION  = PASS
TOKEN_USAGE_ACCOUNTING      = PASS
PROMPT_INJECTION_BOUNDARY   = PASS (机制验证；对抗性真实注入样本 NOT_TESTED)
VISUAL_FORGET               = PASS
DESKTOP_VISION_UI           = PASS
NOTE_CONFIRMATION_E2E       = PASS
TUI_CLI_INTEGRATION         = PASS
REAL_DESKTOP_ACCEPTANCE     = PASS
R4_REGRESSION               = PASS
LEGACY_MEMORY_REGRESSION    = PASS
CODING_AGENT_REGRESSION     = PASS
ARCHITECTURE_GATE           = PASS
OVERALL_R4_1                = CLOSED
R5_READINESS                = READY
```

## Clippy 收口

- 基线隔离副本（`git archive 26438902` 到 `/tmp`，非当前工作区）：`cargo clippy -p leveler-app --lib` 在 `products/codeleveler/leveler-app/src/interactive.rs:12304:41` 报 `clippy::redundant_closure`（`is_none_or(|value| mindspace_id_ok(value))`）；证明为 R4 既有警告，不是 R4.1 引入。证据 `evidence/clippy-baseline-r4.log`。
- 修复：改为 `is_none_or(mindspace_id_ok)`，行为等价；在受影响 8 crates 运行 `cargo clippy --all-targets -- -D warnings` 全 RC=0（`evidence/candidate-clippy.log`）。

## 失败历史

- 初始视觉样本自动评分器大小写 bug 导致 flowchart/architecture 误报 13/16 与 15/21；保留 `evidence/visual-eval-initial-scorer-bug.log`、`evidence/visual-eval/scores-initial-scorer-bug.json`，人工核对 raw 输出后修正评分器并从同一 raw 重评 16/16、21/21（`evidence/visual-eval-rescore.log`、`candidate-visual-eval.log`）。
- 早期真实运行发现透明 PNG 被模型看成黑图，修复为白底合成并保留测试；OCR 模式真实模型填 `answer` 字段，按契约 OCR 丢弃该字段而非拒绝合法结果；均已复测通过。
- 早期 E2E 笔记预填使用不存在的 `asset.filename` 显示为 Asset ID，修复为 `asset.original_filename` 并真实 E2E 复测通过。
- 扩展 E2E 首次运行前未发现的真实问题（PDF page 0 被 saturating_sub 当成 page 1）已修复并新增回归测试。

## NOT_TESTED（不扩大宣称）

真实 Anthropic/其他视觉线路；Windows/Linux Desktop 与正式打包安装；Provider 最终账单对账；更细 SIGKILL 窗口；对抗性真实 Prompt Injection 图像；单页 CPU 渲染独立超时；超大文件/32MiB 长时压力；全 workspace 全部测试/Release/发布级 dogfood（按项目规则不在本轮）。

## 集成与最终 main（2026-12-23）

- 本地 main 集成：**Fast-Forward** 合入候选 `a0b98642`；随后并行任务将 `origin/main` 合入本地 main 形成 merge commit `73ab658a0008be8c0fb3155e99e3ffa999362247`（Tree `579578572555113110113ba07ec62cd7b4bffc79`），R4.1 提交 `971b02c7`/`a0b98642` 为其第一父线祖先；R4.1 文档/证据均已被 Git 跟踪。
- **最终 main 干净构建**：为避开本地 main 工作区中另一并行任务尚未提交的 TUI/CUA 改动（未触碰、未清理其改动，按用户“不得覆盖其他任务改动”保留），从 main HEAD `73ab658a` 创建干净临时副本（非 `/tmp` 路径，避免测试环境的临时目录判定），`cargo build -p leveler-cli --locked` 从零构建 PASS：日志 `evidence/final-main-clean-build.log`，`leveler --version` = `1.0.30 (73ab658a0008)`，二进制 SHA-256 `ed697e436487b950c53b69626842d2072283de2b2f17187beabc836484323956`。
- 最终 main 复验（全部在 `73ab658a` 干净副本上运行，日志均在 `evidence/final-main-*`）：
  - 核心 crates（mindspace/media/memory/model/protocol/provider/storage）PASS；
  - app lib **811 passed / 4 ignored**；MindSpace/Memory/R4.1 integration 11 targets PASS（含 mindspace_integration 16、mindspace_assets 4、mindspace_visual 7、memory_integration 28）；
  - CLI 6/2/4/2/1 PASS，TUI **1981 passed / 23 ignored**，Coding Agent **787 passed**，protocol 167 + schema 3 PASS；
  - workspace check PASS，`./dev arch` PASS（50 packages/64 rules/0 ratchet），受影响 8 crates clippy `-D warnings` PASS；
  - 真实 DeepSeek Provider 测试 PASS（3 次调用；日志 `final-main-real-provider.log`）；
  - 真实 10 类视觉样本评测 PASS（11 次调用，日志 `final-main-visual-eval.log` 与最终 `evidence/visual-eval/`）；
  - 真实 Electron R4.1 E2E PASS（`final-main-desktop-real-run.log`，含笔记确认/Revision/CAS/原件不变/legacy 0/reload，`page_errors=[]`）；
  - 真实 TUI PTY PASS（`final-main-tui-pty.log`，`passed=true`、`requests=2`）；
  - R3 Desktop fixture E2E PASS（`final-main-r3-desktop.log`，note/revision/restore/conflict/search/graph/remember/reload/runtime+bridge recovery）；
  - Desktop build + node 421 tests PASS（`final-main-desktop-tests.log`）。
- 失败历史（最终 main 验证过程中的环境性失败，不隐藏）：首次在 `/tmp` 下临时副本运行集成测试时，`mindspace_disabled`/`mindspace_switch`/`mindspace_language`/`memory_integration` 失败；根因是既有 `is_ephemeral_cwd` 将 `/tmp` 下的工作区视为临时工作区而禁用 legacy memory capture（测试环境因素，非产品回归）；将干净副本移至非临时路径后同名测试全部 PASS（`final-main-app-integration.log`）。该记录不修改产品逻辑。
- 未触碰其他任务：主工作区中并行任务的未提交 TUI/CUA/USAGE 改动保持原样；未执行 reset/clean/stash 清理它们，未替换 Homebrew、未 push/tag/release。R4.1 专属 worktree / 临时 clone 将在最终收口后清理。
- 最终 main 的文档/证据收口提交为包含本报告的提交；验证代码源 commit 为 `73ab658a`（文档提交不改变产品代码/二进制）。
