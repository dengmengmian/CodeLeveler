# Environment Readiness (Phase 0)

## 结论

真实 Desktop、真实 Obsidian 与真实 Provider 验收环境已恢复并跑通基线：Electron 44.5.1、Playwright 1.63.0、Obsidian 1.9.12、Node 24.13.0 与 Rust 1.90.0 均可用。R5 记录的“缺 node_modules/Electron 导致 Desktop BLOCKED”与“Obsidian 未测试”不再是阻断。

## 机器与工具链

| 项 | 实际值 |
| --- | --- |
| OS | macOS 26.6.2 (Darwin 25.6.0, arm64) |
| Branch / worktree | `mindspace-r5-1` / `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r5-1` |
| Base commit | `a4358a53` (main after R5 integration `403ba26f`) |
| Rust | `rustc 1.90.0 (1159e78c4 2025-09-14)` / `cargo 1.90.0` |
| Node / npm / pnpm | `v24.13.0` / `11.6.2` / `12.23.0` |
| Electron | `44.5.1`（`node_modules/electron/dist`，来自本机 `~/Library/Caches/electron` 完整缓存 zip，SHA-256 校验文件来自包内 `checksums.json`） |
| Playwright | `1.63.0`（Desktop devDependency） |
| Obsidian | `/Applications/Obsidian.app` 1.9.12（隔离 `--user-data-dir` + 隔离 `HOME` 启动） |
| Provider | DeepSeek `deepseek/deepseek-flash`，`api_key_env = DEEPSEEK_API_KEY`（不读取/打印密钥值） |

## 恢复动作与结果

1. `products/codeleveler/desktop/npm ci` 安装锁文件依赖；`postinstall install-electron` 从 GitHub CDN 重新下载 `electron-v44.5.1-darwin-arm64.zip` 速度不可接受，且本机缓存已存在同版本完整 zip。终止慢下载后，以缓存 zip 解压到 `node_modules/electron/dist` 并写入 `path.txt`（`Electron.app/Contents/MacOS/Electron`）；`require('electron')` 与 Playwright `_electron.launch` 均验证成功。
2. `cargo build --offline --locked -p leveler-cli` 构建当前 worktree 二进制（`target/debug/leveler`，版本 `1.0.30 (a4358a53a72f-dirty)`）。
3. 真实 Desktop 基线复跑（修改前代码、独立隔离 HOME/Vault/workspace、真实 DeepSeek）：
   - R3 `scripts/r3-mindspace-real.mjs`：EXIT 0（提交中英文提案、审批/提交、新 Session 召回、图谱/搜索/settings、reload persistence；`page_errors=[]`）。
   - R4 `scripts/r4-mindspace-real.mjs`：EXIT 0（真实 PDF 资源、Organizer 提案、审批提交、证据跳转、搜索、reload）。
   - R4.1 `scripts/r41-mindspace-vision.mjs`：EXIT 0（真实图片 OCR、扫描 PDF OCR、文本层 PDF 跳过、理解、人工确认/修正、CAS 冲突、reload persistence）。
4. 真实 Obsidian 基线/扩展：新增 `scripts/r51-obsidian-validation.mjs` 在隔离 profile/Vault 下启动真实 Obsidian，12 组检查 PASS（见 `obsidian-validation.md` 与 `evidence/obsidian/r51-obsidian-evidence.json`）。
5. Desktop 静态基线：`npm run build` PASS、`npm run typecheck` PASS、421 tests PASS；`npm run lint` 基线暴露 `knowledge.mjs` 未纳入 ESLint 浏览器 globals 的 24 个既有 `no-undef` 错误（未掩盖：加入 `knowledge.mjs` 与 `Node` global，随后 lint 0 error）。

## 隔离与安全

- 所有 Desktop/Obsidian/Provider 验收使用 `mkdtemp` 隔离 HOME、配置 `config.toml`、Vault 与 SQLite；不读取、不修改用户真实 `~/.leveler` 知识或记忆数据。
- Obsidian 使用独立 `--user-data-dir` 与 `HOME`，从不打开用户真实 profile/Vault；脚本退出杀进程组并清理临时目录（证据保留在 `evidence/`）。
- 未 Push、未 Tag、未 Release、未替换 `/opt/homebrew/bin/leveler`。

## 结论状态

`ENVIRONMENT_READINESS = PASS`；`REAL_DESKTOP_ACCEPTANCE`、`OBSIDIAN_COMPATIBILITY` 在本轮均已有真机证据（最终候选复跑见 `integration-and-cleanup.md`）。
