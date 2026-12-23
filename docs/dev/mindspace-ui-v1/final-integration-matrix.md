# UI V1 最终验收矩阵（最终 Integration）

- 候选代码提交：`089a9999`（功能/测试/协议）+ `94923d68`（备份 walk race 修复）
- 最终 main 验证提交：`a1f2d6d1`（含 `f9ceefd4` 审核轮询滚动修复；干净构建 `1.0.30 (a1f2d6d1d98a)`）
- 候选干净构建：`1.0.30 (94923d68946c)`，SHA-256 `fd703390e803904f5baae6a7f5bd52c444448320ad2c90e955537464f4a22427`
- 证据根：`docs/dev/mindspace-ui-v1/evidence/`；最终 main 结果见 `evidence/final-main/` 与 `final-main-validation.md`，旧视觉/acceptance/closure/attention/graph10k 截图目录已替换为最终 main 运行输出。

## 自动化门禁

| 套件 | 结果 | 证据 |
| --- | --- | --- |
| Desktop build / typecheck / lint | PASS | `final-integration/validation/desktop-{build,typecheck,lint}.log` |
| Desktop unit | **447 PASS / 0 fail** | `validation/desktop-unit.log` |
| Architecture gate | **PASS**（50 packages / 64 rules / 0 ratchet） | `validation/arch-gate.log` |
| Workspace check (`cargo check --workspace --all-targets --locked`) | PASS | `validation/workspace-check.log` |
| Clippy workspace (`--all-targets -D warnings`) | PASS 0 warnings | `validation/clippy-workspace.log` + `clippy-mindspace.log` |
| Rust `leveler-mindspace`（全 targets） | **138 PASS / 0 fail / 1 ignored（r5_scale 手工 benchmark）** | `validation/rust-mindspace.log` |
| Rust `leveler-client-protocol --all-features` | **177 PASS / 0 fail** | `validation/rust-protocol.log` |
| Rust `leveler-app` MindSpace/Memory targets（8 targets） | **60 PASS / 0 fail** | `validation/rust-app-mindspace.log` |
| Rust `leveler-tui --lib mindspace` | 10 PASS | `validation/rust-tui-mindspace.log` |
| Rust `leveler-memory --lib` | 250 PASS | `validation/rust-memory.log` |
| Rust `leveler-agent --lib` | 788 PASS | `validation/rust-agent.log` |

说明：`rust-mindspace` 首次运行暴露 `backup_while_vault_is_edited_stays_verifiable_and_restorable` 的已存在 walk 竞态（Vault 临时编辑文件在 `read_dir` 与 `symlink_metadata` 间消失），失败日志保留在原始 summary/日志；最小修复后全量 `leveler-mindspace` + clippy 在 `94923d68` 重跑全绿。其余门禁在 `089a9999` 运行，`94923d68` 仅改 `backup.rs`（+15 行），桌面代码相同。

## 真实 Electron 套件（全部来自候选干净提交源码 + 干净 Binary）

| 套件 | 检查数 | 结果 | Page/Console 错误 | 证据 |
| --- | ---: | --- | ---: | --- |
| `mindspace-ui-v1.mjs`（独立窗口/编辑/Reader/Graph/Review/双窗口/重启/维护/视觉矩阵） | 104 | PASS | 0 | `evidence/real-electron/acceptance.json`（19 图） |
| `mindspace-ux-closure.mjs`（Legacy/Disabled/未初始化/空/无权限/外部授权/权限撤销/缺失/OCR 失败/无 Vision/Backup/Restore/Cutover/Forget/Unknown/重连/305 节点有界图） | 42 | PASS | 0 | `evidence/final-electron/closure-evidence.json`（17 图） |
| `mindspace-attention-complete.mjs`（Attention 20 checks） | 20 | PASS | 0 | `evidence/final-integration/attention/attention-evidence.json`（6 图） |
| `mindspace-graph-10k.mjs`（精确 10,000 节点） | 13 | PASS | 0 | `evidence/final-integration/graph10k/graph-10k-evidence.json`（1 图） |
| `mindspace-final-visual.mjs`（4 组×浅/深×1280/960/1600 + 补充视图） | 15 | PASS | 0 | `evidence/final-visual/visual-evidence.json`（40 图 + `gallery.html`） |
| **合计** | **194** | **全 PASS** | **0** | `evidence/final-integration/electron-suite-summary.log` |

## Final Gate（候选阶段）

```text
R5_FINAL_INHERITANCE         = PASS
UI_V1_BRANCH_COMPLETE       = PASS
BRANCH_ISOLATION            = PASS

DESIGN_REFERENCE_V02        = PASS
UX_SIMPLIFICATION           = PASS
REDUNDANT_ACTIONS_REMOVED   = PASS
COPY_SIMPLIFICATION         = PASS

INDEPENDENT_WINDOW          = PASS
CHAT_WINDOW_PRESERVATION    = PASS
WINDOW_LIFECYCLE            = PASS

CODEMIRROR_EDITOR           = PASS
REVISION_CAS                = PASS
INTERNAL_DOCUMENT_READER    = PASS
OCR_SOURCE_COMPARISON       = PASS

GRAPH_10K_ELECTRON          = PASS
GRAPH_INTERACTION           = PASS
GRAPH_SOURCE_CORRECTNESS    = PASS

ATTENTION_FULL_FLOW         = PASS
REVIEW_FULL_FLOW            = PASS
RUNTIME_ERROR_LOCALIZATION  = PASS
LEGACY_E2E_COVERAGE         = PASS

BACKUP_CUTOVER_UI           = PASS
R51_FEATURE_PRESERVATION    = PASS

GRAPHITE_THEME              = PASS
RESPONSIVE_LAYOUT           = PASS
VISUAL_COMPARISON           = PASS
USER_VISUAL_SIGNOFF         = PASS

REAL_ELECTRON_ACCEPTANCE    = PASS
REAL_RUNTIME_ACCEPTANCE     = PASS
DESKTOP_REGRESSION          = PASS
MINDSPACE_REGRESSION        = PASS
CODING_AGENT_REGRESSION     = PASS
ARCHITECTURE_GATE           = PASS

INTEGRATION_CANDIDATE       = PASS
INTEGRATION_READINESS       = READY

LOCAL_MAIN_INTEGRATION      = PASS
FINAL_MAIN_VALIDATION       = PASS
UI_V1_CLEANUP               = PASS

OVERALL_UI_V1               = CLOSED
```

最终 main 干净源码验证提交 `a1f2d6d1`（含审核轮询滚动修复 `f9ceefd4`；首次 `c03bb6ed` 失败的 visual 证据保留）：Desktop 447、arch 50/64/0、workspace check、clippy 0 warnings、Rust 138/177/60/10/250/788、Release clean build、真实 Electron **194/194**（104+42+20+13+15）全 PASS、0 renderer error。Debug `1.0.30 (a1f2d6d1d98a)` SHA-256 `726a930b…`；Release `1.0.30 (a1f2d6d1d98a)` SHA-256 `5118aaa0…`。详见 `final-main-validation.md`。本地 main 已从 `3f80046d` fast-forward 到 `c03bb6ed` 并追加 `f9ceefd4`、`a1f2d6d1` 与 docs/evidence 收尾提交（无 reset/rebase/force/push）。`OVERALL_UI_V1 = CLOSED` 限定在 macOS 本地 V1 范围；Windows/Linux/真实外部 Provider/Obsidian 未在本轮复跑，发布结论仍沿用 R5 Final `NOT_GO`。