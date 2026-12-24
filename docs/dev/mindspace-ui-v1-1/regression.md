# 工程回归

所有结果均来自本轮基线 `b14512cf` + 源码提交 `c50c754c` 派生工作树/最终 main 的干净源码（除 docs-only 追加提交外，源码无后续变化）。Rust 未做任何源码修改。

## Desktop 静态与单测

| 项目 | 结果 | 日志/说明 |
| --- | --- | --- |
| `npm test`（Desktop unit） | **457 PASS / 0 fail** | 基线 447 + 新增 10（frontmatter 6 / related 4）；`evidence/final-main/validation/desktop-unit.log` |
| `npm run lint` | **PASS** | `evidence/final-main/validation/desktop-lint.log` |
| `npm run typecheck` | **PASS** | `evidence/final-main/validation/desktop-typecheck.log` |
| `npm run build`（`gen-command-policy --check` + `check.mjs`） | **PASS** | 桌面 JS 语法检查通过 |

## 真实 Electron 套件

| 套件 | 检查数 | 结果 | Renderer Error | 截图 | 证据 |
| --- | ---: | --- | ---: | ---: | --- |
| V1.1 专项 `mindspace-ui-v1-1.mjs` | 68 | **PASS** | 0 | 17 | `evidence/real-electron/acceptance.json`（分支）+ `evidence/final-main/real-electron/acceptance.json`（最终 main 复验） |
| UI V1 回归 `mindspace-ui-v1.mjs` | 104 | **PASS** | 0 | 19 | `evidence/regression/ui-v1/acceptance.json` + 最终 main `evidence/final-main/ui-v1/acceptance.json` |
| UX closure 回归 `mindspace-ux-closure.mjs` | 42 | **PASS** | 0 | 17 | `evidence/regression/ux-closure/closure-evidence.json` + 最终 main `evidence/final-main/ux-closure/closure-evidence.json` |
| final visual 回归 `mindspace-final-visual.mjs` | 15 | **PASS** | 0 | 40 + gallery | `evidence/regression/final-visual/visual-evidence.json` + 最终 main `evidence/final-main/final-visual/visual-evidence.json` |

V1 回归覆盖：独立 MindSpace 窗口、双窗口并发/关闭/重启、文件树与多标签、CodeMirror 6 读写、草稿/CAS 冲突/恢复、Revision、真实 PDF/图片/DOCX/TXT、OCR/视觉对照、提案批准/提交/冲突、图谱全局/局部/筛选/源节点、R5.1 维护、响应式与主题。

UX closure 回归覆盖：Legacy/Disabled/未初始化/空 Vault/无权限 Space、外部来源未授权→授权→撤销、文件缺失、OCR 失败/无 Vision、Backup/Verify/Restore/Displaced、Cutover/Rollback、Forget、Review Defer/Resume/Reject/Conflict/保留人工/重新评估/Unknown 30s 超时、断线重连、305 节点有界图。

final visual 回归包含 1600/1280/960 浅深色 40 张图与 `visual_review_actions_reachable_in_viewport`（跨 5s 轮询保持滚动位置）等 15 项 / 0 fail。

## Rust / 架构门禁

| 命令 | 结果 | 证据 |
| --- | --- | --- |
| `cargo check --workspace --all-targets --locked`（离线缓存 USTC 镜像配置） | **PASS**（3m32s） | `evidence/final-main/validation/workspace-check.log` |
| `./dev arch` | **PASS**：50 packages / 64 rules / 0 ratchet | `evidence/final-main/validation/arch-gate.log` |
| `cargo test -p leveler-mindspace --lib` | **53 PASS / 0 fail** | `evidence/final-main/validation/rust-mindspace-lib.log` |
| `cargo test -p leveler-client-protocol --all-features` | **177 PASS / 0 fail**（167+1+3+6） | `evidence/final-main/validation/rust-protocol.log` |
| `cargo test -p leveler-app --test mindspace_integration` | **17 PASS / 0 fail** | `evidence/final-main/validation/rust-app-mindspace.log` |

- Rust 源码与 `b14512cf` 相同，未重跑高成本真实 Provider eval；Legacy Memory / Coding Agent / R5.1 后端逻辑未触及，既有主线最终验证（见 main 历史 `docs/dev/mindspace-ui-v1/final-main-validation.md`）保持有效，`cargo check --workspace --all-targets --locked` 对全部 targets 通过。
- `cargo` 离线构建使用临时 `CARGO_HOME=/tmp/v11-cargo-home` 指向已缓存 USTC sparse index（环境仅有镜像网络），未修改仓库 Cargo 配置或 `Cargo.lock`。
