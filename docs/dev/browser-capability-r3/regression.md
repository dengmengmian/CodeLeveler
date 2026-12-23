# R1 / R2 / R3-B0 回归

## 真实浏览器回归（最终候选源码）

| 套件 | 结果 | 证据 |
| --- | --- | --- |
| `r2_real_browser`（中性 wrapper 开放候选 product=None：首次/Live 验证缓存、页面操作、inspect、screenshot、tab/ref） | 1/1 PASS | `evidence/real-browser/r3b0-r2.log` |
| `r3b0_real_browser`（popup 20 轮、popup 归属、snapshot 失败/并发、同 Profile 冲突、20 轮 Cookie+优雅关闭、已退出 shutdown、性能 probe、open candidate） | 8/8 PASS | `evidence/real-browser/r3b0-r2.log` |
| `r3b_multi_instance`（6 项） | 6/6 PASS | `evidence/real-browser/r3b-r3d.log` |
| `r3d_recovery`（5 项含 child helpers） | 5/5 PASS | 同上 |
| `r3c_profiles_modes`（4 模式、20/10/10 轮、双 Profile 10 轮、manual open、临时清理） | 5/5 PASS | `evidence/real-browser/r3c.log` |
| `r3d_side_effect_integrity` | 1/1 PASS | `evidence/real-browser/r3d-side-effect.log` |

说明：`r3b0_real_browser` 真实失败（并发 popup 归属）在首轮暴露并修复，详见 [issue-resolution.md](issue-resolution.md)。中性 wrapper 用于产品无关开放候选路径，不冒充真实 Brave/Edge（见 R45）。

## 关键历史契约映射

| 门禁 | 覆盖 |
| --- | --- |
| R3-B0：同 Session capability 激活恢复 | R3-B0 capability-resume 测试（workspace gate）+ P11 真实 Provider |
| R3-B0：持久 Cookie 优雅关闭 | 20 轮真实测试通过（avg 58.6ms，max 77ms） |
| R3-B0：window.open / Popup opener 归属 | 20 轮 + delayed popup ownership + 本次并发 opener 修复 |
| R3-B0：Snapshot Generation | snapshot failure/concurrency + 新 unit failed_snapshot_commit |
| R3-B0：Server capability 投射一致 | P17 + R3-B0 server capability 测试 + workspace gate |
| R3-B0：同 Profile 资源冲突保护 | r3b/r3c/r3d/P10/Desktop conflict |
| R1：失效 wrapper/非可执行/环境隔离/进程树回收/CDP pending/状态准确/默认不可用显式候选/Full-Auto-Restricted/无关进程安全 | `acceptance`、`selection`、权限/工具契约与 workspace gate；r3d unrelated sleep 存活 |
| R2：系统发现/零配置/候选身份/签名信任/通用 CDP/程序变化失效/手动添加/测试连接/Desktop 列表/去重/能力协商/信任标记/三工具/旧配置兼容 | `r2_discovery`、`r2_selection`、`selection`、`r2_config`、`r2_real_browser`、P18/P19，Desktop build/test 420 |

## 确定性/工程测试（本轮针对性命令）

| 命令/范围 | 结果 |
| --- | --- |
| `cargo test -p leveler-browser --lib` | 112/112 |
| `cargo test -p leveler-app --lib browser_profiles` | 6/6 |
| `cargo test -p leveler-tools --test browser_surface --test schema_contract --test surface_contract` | 4 + 3 + 9 全通过 |
| `cargo test -p leveler-cli --bin leveler browser_profile_command_tests` | 1/1 |
| Desktop `npm run build` + `npm test` | 通过；420/420 |
| `./dev arch` | PASS（50 packages / 64 rules / 0 ratchet） |
| `cargo fmt --all -- --check` | PASS |
| Workspace 确定性测试（`env -u NODE_OPTIONS cargo test --workspace --locked --no-fail-fast`） | 见 [final-gates.md](final-gates.md)；日志 `evidence/final-gates/workspace-tests.log` |
| 权限/Server/TUI 契约 | workspace gate 中 `leveler-tools`、`leveler-server`、`leveler-tui`、`leveler-agent` 测试覆盖（含 Esc `start_next` reducer 测试、Server 安全/策略 HTTP 测试、权限模式契约） |

R1/R2/R3-B0 无未关闭回归；本轮新增的 r3b/r3c/r3d/side-effect 与全部 deterministic 用例通过。
