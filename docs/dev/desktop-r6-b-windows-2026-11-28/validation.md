# R6-B Windows 验证记录

日期：2026-11-28  
状态：进行中（每条命令与结果执行后填入）

## 1. 桌面静态与单测

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 语法/协议 | `npm run build` | 待记录 |
| 类型 | `npm run typecheck` | 待记录 |
| Lint | `npm run lint` | 待记录 |
| 单测 | `npm test` | 待记录（此前 294 tests / 292 pass / 2 skipped） |

## 2. Rust

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| Windows 路径/命令单元 | `cargo test -p leveler-execution --lib windows` | 待记录 |
| 别名/设备名/ADS | `cargo test -p leveler-execution --lib windows_name_aliases` | 待记录 |
| 媒体 reparse | `cargo test -p leveler-media --lib` | 待记录 |
| Artifact 分页（Windows） | `cargo test -p leveler-app --test tool_output_query` | 待记录 |
| 图片附件 | `cargo test -p leveler-app --test image_attachment` | 待记录 |
| 预算投影 | `cargo test -p leveler-app --test budget_status` | 待记录 |
| 权限 V2 真机矩阵 | `WINDOWS_PERMISSION_V2_REPORT=... cargo test -p leveler-app --test windows_permission_v2_acceptance -- --ignored` | 待记录 |
| 受限 Shell 真机 canary | `LEVELER_CANARY_EVIDENCE=... cargo test -p leveler-execution --test windows_security_canary -- --ignored` | 待记录 |
| Secret Broker 边界 | `scripts/secret_broker_windows_acceptance.ps1` / test | 待记录 |
| Task Scheduler | `LEVELER_TASK_SCHEDULER_ACCEPTANCE=1 ...` | 待记录 |

## 3. Desktop GUI

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 首次使用 | `node scripts/product.mjs` | 待记录 |
| Plan/Goal/Steer | `node scripts/modes.mjs` | 待记录 |
| 对话重复输出回归 | `node scripts/r6a-duplicates.mjs` | 待记录（Windows synthetic peer 需适配） |
| MCP | `node scripts/mcp-desktop.mjs` | 待记录 |
| Skills | `node scripts/skills-desktop.mjs` | 待记录 |
| Memory | `node scripts/r6-memory.mjs` | 待记录 |
| Review | `node scripts/review-desktop.mjs` | 待记录 |
| 搜索 | `node scripts/search-desktop.mjs` | 待记录 |
| Slash | `node scripts/commands-slash.mjs` | 待记录 |
| 文件/Diff | `node scripts/files-and-tabs.mjs` / `files-agent.mjs` | 待记录 |
| 图片 | `node scripts/image-input.mjs` / `tool-images.mjs` | 待记录 |
| Artifact | `node scripts/r2c-tool-output.mjs` | 待记录 |
| 预算 | `node scripts/budget-desktop.mjs` | 待记录 |
| 安装/卸载 | `node scripts/windows-install-acceptance.mjs` | 待记录 |
| 安装版真机 Dogfood | `node scripts/installed-dogfood.mjs` | 待记录 |

## 4. CI

| 检查 | 结果 |
| --- | --- |
| `.github/workflows/ci.yml` YAML 解析 | 待记录 |
| Desktop Windows 矩阵 job 配置 | 静态审查 |
| Windows 安装器 job 配置 | 静态审查（无 GitHub 远端运行） |

## 5. 未验证/环境限制

- 纯标准用户令牌（本机无第二标准用户）。
- 真实 GitHub Actions 运行（本轮不 push）。
- 代码签名/公证/自动更新（R6-C）。
- ARM64。
