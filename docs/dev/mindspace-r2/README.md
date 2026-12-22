# MindSpace R2 · Automatic Memory & Knowledge Governance

状态：R2 实施与验收记录（专项分支 `mindspace-r2`，基线 `main` = `8380b4f2fb5c2c3c5854001d851e9b7c94539b93` / R1 已完成并合入）。本目录所有实现/验证细节均以本分支代码与 `evidence/` 日志为准；R3（TUI/Desktop/typed protocol UI）不在本轮范围。

## 1. 结论先行

- R2 在 R1 知识底座之上完成了：Capture 自动接入 MindSpace Observation/Source、Dream 结构化 Proposal（永不直接写 Vault）、宿主风险策略与审批/提交、legacy/MindSpace/disabled 单后端路由、跨 Session 有界 recall 注入、turn settle/idle/daily/weekly/restart 调度恢复、forget 归一化文本抑制、文件工具 Vault/state 写保护。
- `[mindspace].enabled` 默认 `false`，旧 Memory 行为、数据与 CLI 完全保留；启用必须显式初始化 Space 并绑定 workspace，未初始化或绑定冲突 fail closed，不会静默回退 legacy。
- 真实 DeepSeek（`deepseek/deepseek-flash`）已跑通 App 运行时闭环与真实 `leveler` 二进制本地 daemon 闭环（含真实模型 Capture→Dream→CLI 审批/提交→新 Session recall）；没有读取真实用户 Vault/State，所有测试均在临时 HOME/Vault/state 中执行。
- 未 Push、未打 Tag、未发布、未替换 `/opt/homebrew/bin/leveler`（仍为 `1.0.30 (c78171b74cdb)`）。

## 2. 文档索引

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | R2 总结、最终 Gate 判定、六个问题回答、剩余风险 |
| [implementation-ledger.md](implementation-ledger.md) | 文件级实现台账、共用/新增原因、兼容性 |
| [capture-integration.md](capture-integration.md) | CaptureStore 参数化与 MKP Observation/Source 接入 |
| [dream-proposal-integration.md](dream-proposal-integration.md) | Dream 结构化提案、风险策略、外部计划恢复与 CLI 审批 |
| [backend-routing.md](backend-routing.md) | 单后端路由、默认关闭、fail-closed、切换不双写 |
| [recall-evaluation.md](recall-evaluation.md) | 有界 recall、查询规划、Prompt 注入与真实模型结果 |
| [scheduling-recovery.md](scheduling-recovery.md) | 调度触发、持久标记、重启补偿与租约 |
| [security-and-forget.md](security-and-forget.md) | 隐私脱敏、Prompt Injection、证据等级、Forget 抑制、Vault 保护 |
| [real-provider-acceptance.md](real-provider-acceptance.md) | 真实 Provider 与真实产品二进制验收记录 |
| [legacy-regression.md](legacy-regression.md) | Legacy Memory 回归与架构门禁 |
| [r3-interface-readiness.md](r3-interface-readiness.md) | R3 UI/协议接口就绪度与边界 |
| [acceptance-matrix.md](acceptance-matrix.md) | R2-01..R2-15 与最终 Gate 对照 |
| `evidence/` | baseline 与最终验证日志（无密钥、无真实用户数据） |

## 3. 快速验证命令（临时 HOME，不接触真实用户数据）

```bash
cargo test -p leveler-mindspace
cargo test -p leveler-memory
cargo test -p leveler-app --test mindspace_integration
cargo test -p leveler-app --test mindspace_scheduler
cargo test -p leveler-app --test mindspace_disabled
cargo test -p leveler-app --test mindspace_fail_closed
cargo test -p leveler-app --test mindspace_switch
cargo test -p leveler-cli --test mindspace_commands
./dev arch
```

真实 Provider 测试默认 `#[ignore]`，需要环境中的 `DEEPSEEK_API_KEY`（测试代码不打印密钥）：

```bash
cargo test -p leveler-app --test mindspace_real_provider -- --ignored --nocapture --test-threads=1
cargo test -p leveler-cli --test mindspace_real_product -- --ignored --nocapture --test-threads=1
```
