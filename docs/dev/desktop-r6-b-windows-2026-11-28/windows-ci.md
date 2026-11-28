# R6-B Windows CI

日期：2026-11-28  
状态：进行中（本地验证后补结果）

## 1. 本轮 CI 变更

`.github/workflows/ci.yml`：

1. `desktop` job 从单一 Ubuntu 改为 `[ubuntu-22.04, windows-latest]` 矩阵：
   - `npm ci --ignore-scripts`
   - `npm run build`（协议生成检查 + 全部 `.mjs/.cjs` 语法检查）
   - `npm run typecheck`
   - `npm run lint`
   - `npm test`（294 个桌面单测，Windows 已本地跑绿）
2. 新增 `desktop-windows-package` job：
   - Windows Rust release 构建 `leveler-cli` + `leveler-win-confine`
   - `npm ci`
   - `node scripts/package-windows.mjs`
   - 静默 per-user 安装、检查 app/runtime/confine/vcruntime、执行 `leveler.exe --version`、静默卸载、确认 app 被移除
   - 上传安装器与 manifest

## 2. 不在公开 CI 中

- 真实 Provider 调用、真实 GUI dogfood、真实 Task Scheduler 登录触发、签名/公证。
- 这些需要真实桌面会话或凭据，按仓库既有原则留在受控真机验收，不塞入公开 CI。
- Windows 安全 canary（`windows_` 测试、Task Scheduler acceptance）原本已在 `check` job 中；本轮不降低。

## 3. 本地对应验证

| CI 步骤 | 本地命令 | 结果 |
| --- | --- | --- |
| 桌面语法/类型/lint/单测 | `npm run build && npm run typecheck && npm run lint && npm test` | 待记录 |
| Rust Windows 构建 | `cargo build --release -p leveler-cli -p leveler-win-confine` | 待记录 |
| 安装器 | `node scripts/package-windows.mjs` | 待记录 |
| 安装/卸载 smoke | `scripts/windows-install-acceptance.mjs` | 待记录 |
| Windows 安全 canary | `cargo test -p leveler-execution --test windows_security_canary -- --ignored` | 待记录 |
| Task Scheduler | `LEVELER_TASK_SCHEDULER_ACCEPTANCE=1 cargo test -p leveler-schedule --test task_scheduler_acceptance` | 待记录 |

## 4. 安全

- CI 不打印 Provider 配置或密钥。
- 安装 smoke 使用 runner 临时目录，不读取用户 Profile。
- 未签名安装包只作为 RC 产物；测试证书不冒充正式签名。
- 不关闭 Defender/系统安全策略来换取 PASS。
