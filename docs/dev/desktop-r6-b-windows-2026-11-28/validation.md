# R6-B Windows 验证记录

日期：2026-11-28  
所有命令在本机真实 Windows 11（build 26300）执行；测试 Provider 只用于确定性 GUI 场景，真实 Provider 用于安装版 Dogfood。

## 1. 桌面静态与单测

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 语法/协议 | `npm run build` | **PASS** |
| 类型 | `npm run typecheck` | **PASS** |
| Lint | `npm run lint` | **PASS** |
| 单测 | `npm test` | **PASS**：294 tests / 292 pass / 2 skipped（仅 macOS application icon） |

日志：`evidence/logs/desktop-final-checks.log`、`desktop-unit-win-final.log`。

## 2. Rust

| 检查 | 结果 |
| --- | --- |
| `cargo test -p leveler-execution --lib windows` | **81 passed / 0 failed**（含路径别名、Job 树、confine canary） |
| `cargo test -p leveler-execution --test windows_security_canary -- --ignored --test-threads=1` | **5 passed**；4 个已知缺失命名路径缺口如实记录 |
| `cargo test -p leveler-media --lib` | **21 passed**（含 junction） |
| `cargo test -p leveler-app --test tool_output_query` | **1 passed**（Windows PowerShell 大输出/分页） |
| `cargo test -p leveler-app --test image_attachment` | **5 passed** |
| `cargo test -p leveler-app --test budget_status` | **2 passed** |
| `cargo test -p leveler-app --test windows_permission_v2_acceptance -- --ignored --test-threads=1` | **4 passed** |
| `scripts/secret_broker_windows_acceptance.ps1` | 自动项全部 ok；提交前运行，唯一失败为工作树不干净的前置检查 |
| Task Scheduler acceptance | **PASS**（trigger/execution/dedup VERIFIED） |

证据：`evidence/security/`、`evidence/scheduler/`、`evidence/logs/`。

## 3. Desktop GUI

| 检查 | 结果 |
| --- | --- |
| `product.mjs`（首次使用/文件/设置/关闭重开） | **PASS** |
| `modes.mjs`（Plan/Goal/Steer/重启） | **PASS** |
| `multi-desktop.mjs`（两 Desktop 共享 Runtime） | **PASS** |
| `budget-desktop.mjs`（软提醒/硬限制） | **PASS** |
| `interactions.mjs`（审批/拒绝/取消/工具历史） | **PASS** |
| `mcp-desktop.mjs`（stdio + HTTP MCP） | **PASS** |
| `skills-desktop.mjs` | **PASS** |
| `r6-memory.mjs` | **PASS** |
| `review-desktop.mjs` | **PASS** |
| `search-desktop.mjs` | **PASS** |
| `commands-slash.mjs` | **PASS** |
| `files-and-tabs.mjs`（树/预览/Diff/标签/响应式/重启） | **PASS** |
| `files-agent.mjs`（Agent 新建/修改/删除/重命名/Diff） | **PASS** |
| `tool-images.mjs`（工具图片/历史/缺失） | **PASS**（用户图走选择器；剪贴板 NOT VERIFIED） |
| `image-input.mjs` | **PARTIAL**：选择器多模态请求/双图历史诊断通过；剪贴板图片粘贴与脚本后段等待未通过 |
| `r2c-tool-output.mjs` | **PASS** |
| `model-picker.mjs` | **PARTIAL**：真实模型显示/选择器打开通过；完整脚本在真实 Provider 等待阶段超时 |
| `provider-onboarding.mjs` | **NOT VERIFIED**：要求 bigmodel 真实配置 |
| `r6a-duplicates.mjs` | 未运行：synthetic peer 使用 shebang 包装器，Windows 无法 spawn；重复输出由 Dogfood/单元测试覆盖 |
| `ime-real-harness.mjs` | **NOT VERIFIED**：harness 驱动 macOS 输入法；Windows IME 未实测 |
| OS 级文件拖放 | **NOT VERIFIED**：`image-input.mjs` 使用 renderer `DragEvent`，未从 Explorer 发起真实拖放 |

## 4. 安装与真实 Dogfood

| 检查 | 结果 |
| --- | --- |
| `windows-install-acceptance.mjs`（干净安装器） | **PASS**：SHA-256 `86c0466d…0318`；安装 19.0 s；Runtime `1.0.29 (86dbc6ee368d)`；测试回合、空闲退出、卸载、数据保留、快捷方式 |
| `installed-dogfood.mjs`（安装版真实 Provider，多文件任务 + Steer + Diff + 重启） | **PASS**：5 tests OK；543 ms 连接；回合计 40.6 s；重启同一 Runtime |
| `installed-goal.mjs`（安装版真实 Goal） | **PASS**：20.5 s，`goal-proof.txt` + `update_goal` |
| `recovery.mjs`（干净 Runtime + 测试 Provider） | **PASS**：Runtime daemon SIGKILL 后同 Session 恢复；bridge SIGKILL 后自动重连；Provider/工作区失败 |
| MCP / Skills / Memory / Review real dogfood | **PASS**（source Desktop + 本轮 Windows 修复 runtime 构建；非最终打包副本；证据见 `evidence/dogfood-*`） |

## 5. CI

- `.github/workflows/ci.yml` YAML 解析通过；新增 Windows Desktop matrix 与 installer job。
- 未 push，GitHub 远端未运行。

## 6. 未验证/环境限制

- 纯标准用户令牌（本机无第二标准用户）。
- 剪贴板图片粘贴。
- GitHub Actions 远端运行。
- ARM64、正式签名、自动更新（R6-C / 范围外）。
- 内置终端 Windows 不支持。
