# Browser Capability R4 最终报告（macOS 范围关闭）

## 结论

- **macOS 范围内 Browser Capability R4 工程关闭完成**：真实 CFT + 官方便携 Brave、真实 GLM（主）与 DeepSeek（次）Provider、业务 T01–T10、多 Agent MA01–MA10、Desktop/CLI/TUI/Server、性能/资源/61 分钟干净 Soak、历史回归与最终门禁均有真实证据；**False Completion = 0（0 / 34 独立计分真实样本 + Desktop/Brave/TUI/Server 断言）**。
- **平台边界**：`MACOS_VALIDATION = PASS（R4 范围）`；`SAFARI_REAL_VALIDATION = NOT_TESTED`；`LINUX_REAL_VALIDATION = DEFERRED`；`WINDOWS_REAL_VALIDATION = DEFERRED_BY_USER_DECISION`；发布资格 **NOT_GO（未执行 Release/RC）**。macOS 关闭不等于全平台/全浏览器/发布资格。
- **最终候选**：commit `f564963bb2634df8ec76adcce792af4b0e933ced` / tree `94463aa1b5d57cd3b45985b2b1c2b3f68ed0fa25`；release `1.0.30 (f564963bb263)`，SHA-256 `82c71f578d53bb558411a69d1a540b0673f48f57fe14379f5eb412008c60255f`，108,839,464 bytes；干净提交构建，无 dirty/UNTRUSTED。安装版与 Homebrew symlink 未变。
- **本轮修复的真实问题**：
  1. 发现性能冗余（配置未变仍重扫、CLI/Desktop 重复扫描）：`a2b00cc9` 修复；CLI `browser list` 20 样本中位 **174.87→97.26 ms（−44.4%）**；剩余 ~76ms 为不可跳过的 OS 查询+身份/签名校验（Safari 29.26ms、Firefox 31.57ms、ego 11.75ms 等）。
  2. `environment` 工具描述歧义稳定复现（改前 2/3 trial schema error）：`9f16aacc` 仅澄清描述（schema 不放宽、3 工具不变、无自然语言控制）；改后 3/3 无错误、env 传错=0、wall 18.6–28.9s；schema token 1005→1119（+114）。
  3. 纯 clippy 语法整理：`f22eacfc`；最终门禁重建并重跑真实证据。
- **本地集成与清理**：已 fast-forward 合入本地 main `0bda824152ad31743ba0b53496c8fc4f5e3393ad`（tree `ad1308093a8cf152167eeab0505d2a364a2f5757`）；production 路径自 `f564963b` 无变化（仅验收脚本/docs/evidence）；R4 worktree、本地分支与临时资源（含隔离 Brave 副本）已清理；`origin/main` 未推送（仍 `4ebac42f`），无 tag/release，正式安装未替换。
- **真实浏览器**：CFT 159.0.8154.112 全链路；Brave 159.1.101.68（官方 DMG 校验+Developer ID `KL8N8XSYF4` 签名，隔离临时副本）发现 `brave:c66c1b39`、15/15 CDP caps、Provider 任务、Headed/Headless profile 全部通过，未系统安装。Safari/ego/Firefox 限制明确；未修改用户设置/未杀用户进程。
- **Soak**：干净 61 分钟受控 Soak（修复 harness 自身旧 tab 累积问题后重跑，见 [soak-test.md](soak-test.md)）：906 cycles，0 errors/failed；main_saves 906 + headed 75 = 服务端 saves 981（popup 151/requests 5246；精确一致）；活跃进程 14–27、RSS 求和峰值 2,989 MB、host FD≤22；live root 磁盘 0→374.8 MiB 为 Chrome 自身缓存（关闭释放），结束 0 残留/0 ephemeral；另见剩余风险。
- **架构**：`leveler-browser` 仅依赖 `leveler-core`（无产品/Coding 依赖）；3 个原生工具、无新枚举/Backend/Pool/服务/DB；独立最小宿主 crate 实验通过（only leveler-browser+leveler-core 导航/快照/关闭）；`./dev arch` PASS。
- **开放风险**：FullAccess 下 raw CDP 端口可由 command 访问（T10 观察，服务器返回 UPLOAD UNSUPPORTED，未伪造成功）；Safari/Windows/Linux 平台未测；真实外部认证/多租户/发布门禁不在本轮；详见 [remaining-risks.md](remaining-risks.md)。

## 平台状态表

| 项 | 状态 | 证据摘要 |
| --- | --- | --- |
| macOS 核心产品 | PASS（R4 范围） | 见本报告与 [final-gates.md](final-gates.md) |
| Safari 真机 | NOT_TESTED | 未动用户设置/会话；opt-in/WebDriver 契约确定性测试 |
| ego lite | UNSUPPORTED（边界保持） | 显式 browser test 拒绝；无进程变化；Skill 独立 |
| Linux | LINUX_REAL_VALIDATION = DEFERRED | 无授权真实 Linux VM/裸机；容器不替代；Linux 解析测试 PASS；交叉编译器缺（环境） |
| Windows | WINDOWS_REAL_VALIDATION = DEFERRED_BY_USER_DECISION | 用户决定后续 Windows 真机专项；清单见 windows-deferred.md |
| 发布资格 | NOT_GO | 未做 Release/RC；未 push/tag/release/安装替换 |

## 验证统计（最终候选）

| 维度 | 结果 |
| --- | --- |
| 真实 Provider GLM | 业务 T01–T10（T08=Server T08/MA07）；多 Agent MA01–MA10；环境试验 3（改后）；Resume 3（T06+2）；Side-effect 5（before1/during3/kill1）；Desktop 任务；TUI 12 checks；Server 场景 7 组 |
| 真实 Provider DeepSeek | 4/4 PASS（DS_ENV_1/2、DS_T05、DS_MA）；0 tool error；其中 env_act=0 |
| 真实浏览器套件 | acceptance 12/12；r3b0 8/8；r3b 6/6；r3c 5/5；r3d 5/5；side-effect 1/1；r2_real_browser（Brave）1/1 |
| 产品入口 | Desktop env/conflict/task 全 PASS + 420/420 unit；CLI 13/13；TUI 12/12；Server T08/MA03/06/07/09/10/ISOLATION/SHUTDOWN PASS；TUI Esc/Steer/Queue/Resume 实证 |
| 性能/资源 | discovery 97.26ms（旧174.87）；in-process 75.67ms；资源场景全 PASS；61min Soak 906 cycles/0 错误/0 残留/server saves 981 精确一致 |
| 回归/门禁 | Rust workspace tests/clippy/check/fmt/arch、Desktop build/test、真实回归；详见 final-gates |

## 证据入口

- 结构与脱敏数据：`evidence/provider/`、`business/`、`multiagent/`、`server/`、`desktop/`、`cli/`、`tui/`、`browser/`、`perf/`、`resources/`、`soak/`、`side-effect/`、`runtime-reuse/`、`linux/`、`final-gates/`。
- 中文自包含离线报告：[final-report.html](final-report.html)（15 节，内嵌真实数据、SVG/CSS 图表，无外部依赖）。
- 所有证据与文档不含 API key、真实 Cookie/Token、用户 Profile、浏览器二进制或未脱敏真实用户名/路径。
