# R6-B Windows CI

日期：2026-11-28  
结果：**配置完成；未在 GitHub 远端运行（本轮不 push）**

## 1. 变更

`.github/workflows/ci.yml`：

1. `desktop` job 改为 `[ubuntu-22.04, windows-latest]` 矩阵：
   - `npm ci --ignore-scripts`
   - `npm run build`（协议生成检查 + 全部 `.mjs/.cjs` 语法）
   - `npm run typecheck` / `npm run lint` / `npm test`
2. 新增 `desktop-windows-package`：
   - Windows release 构建 `leveler-cli` + `leveler-win-confine`
   - `npm ci`、`node scripts/package-windows.mjs`
   - 静默 per-user 安装；验证 `CodeLeveler.exe`、`resources/runtime/leveler.exe`、`leveler-confine.exe`、`vcruntime140.dll`；执行 Runtime `--version`；静默卸载并确认程序移除
   - 上传安装器、manifest

YAML 已用 `js-yaml` 解析通过。公开 CI 不执行真实 Provider、真实 GUI、签名。

## 2. 本地等价验证

| 项 | 结果 |
| --- | --- |
| `npm run build && typecheck && lint && test` | **PASS**（294 tests，292 pass，2 macOS-only skip） |
| Windows release 构建 | **PASS**（`leveler-cli` + `leveler-win-confine`） |
| Windows 安装器 | **PASS**（NSIS per-user，见打包报告） |
| 安装/卸载 smoke | **PASS**（见安装验收） |
| 安全 canary | **PASS**（见安全报告） |
| Task Scheduler acceptance | **PASS** |

## 3. 安全

- 不打印 Provider 配置或密钥；安装 smoke 使用 runner 临时目录。
- 未签名安装器仅作 RC，不冒充正式签名；未关闭 Defender/系统策略。
- 真实桌面/Provider 门禁保持在受控真机，不塞入公开 CI。

## 4. 未验证

- GitHub Actions 的实际 Windows matrix / installer job：本轮未 push，未运行。
- 远端 runner 是否有可用的非 Session 0 桌面：GUI 不在 CI 范围内。
