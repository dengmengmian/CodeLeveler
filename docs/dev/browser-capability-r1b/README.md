# Browser Capability R1-B — Zero-Configuration Browser Discovery

阶段：R1-B（Zero-Configuration Browser Discovery）
状态记录时间：2026-12-22 UTC

## 结论

R1-B 实现阶段完成：系统原生只读发现（macOS Launch Services/Info.plist 实机验证；Windows 注册表/App Paths 与 Linux XDG Desktop/MIME/Flatpak/Snap 安全解析与 fixture）、统一候选身份/信任/协议提示、默认选择与 Session 复用、Browser 工具暴露与默认失败解耦（I-03）、Desktop 发现列表/重新扫描/状态原因、运行期刷新，以及真正零配置的真实 Chrome for Testing + 真实 Provider 端到端任务。

最终产品提交：`0af443adb498b8664c7bdc93990165beade67449`（tree `a78c4f9a47fe5e2043a37becdbf08a36494d8419`），候选 release 二进制 `1.0.30 (0af443adb498)`，SHA-256 `c796895a06b921ccd8e5f792b5123e58cdd02e4d817818cd7a8f21ce90701e30`。起始基线为 R1-A 集成后的 main `ce744431`（tree `19306df4…`）。

## 文档索引

| 文件 | 内容 |
| --- | --- |
| [report.md](report.md) | R1-B 总报告、范围、结果、限制 |
| [implementation.md](implementation.md) | 实现说明与模块 Owner |
| [discovery-architecture.md](discovery-architecture.md) | 原生发现管线、只读边界、输入注入与缓存/刷新 |
| [platform-discovery-matrix.md](platform-discovery-matrix.md) | macOS / Windows / Linux 发现来源与验证状态 |
| [candidate-identity.md](candidate-identity.md) | 候选身份、预设、去重、信任与指纹 |
| [tool-exposure.md](tool-exposure.md) | 能力暴露、默认失败、模型可见错误与候选 |
| [desktop-validation.md](desktop-validation.md) | 真实 Electron Desktop 设置页验收 |
| [zero-configuration.md](zero-configuration.md) | 真正零配置端到端证据链 |
| [issue-resolution.md](issue-resolution.md) | R0 问题去向与 R1-B 更新 |
| [validation.md](validation.md) | 测试、门禁、真实验收汇总 |
| [real-browser.md](real-browser.md) | 真实浏览器/OS 发现/回归验收 |
| [real-provider.md](real-provider.md) | 真实 Provider 零配置与默认失败任务 |
| [performance.md](performance.md) | R1-A → R1-B 性能对比 |
| [integration.md](integration.md) | 本地提交、main 集成与清理 |
| [evidence/](evidence/) | 脱敏证据与截图 |

## 最终状态（R1-B）

| 门禁 | 状态 | 摘要 |
| --- | --- | --- |
| SOURCE_IDENTITY | PASS | canonical repo、base/commits/tree、候选二进制 SHA-256 已记录 |
| OS_NATIVE_DISCOVERY | PASS（macOS 实机；Windows/Linux fixture DEFERRED 实机） | macOS Launch Services/Info.plist 发现 CFT 非标准 dogfood 路径；Windows/Linux 安全解析与拒绝 shell/批处理/沙箱 Exec |
| CANDIDATE_IDENTITY | PASS | 开放候选模型、产品预设、渠道/版本、去重、多版本保留、身份指纹 |
| TRUST_AND_EXECUTION | PASS | 发现只读零执行；PATH/未知候选不自动执行；已知预设+注册来源合格可自动；无第二权限系统 |
| DEFAULT_SELECTION | PASS | 显式 > 配置 > 合格 OS 默认可选 CDP → Chrome/Edge/Chromium；Safari 保持 opt-in；失败不静默替换 |
| TOOL_EXPOSURE | PASS | 默认产品失败但存在其他受支持候选时 Browser pack 仍暴露；无候选时 capability detail 给出原因；有 live 保持 |
| SETTINGS_DISCOVERY | PASS | Desktop 设置页面真实 Electron 渲染/操作/重扫/保存/重启提示/空态/长路径/键盘 |
| RUNTIME_REFRESH | PASS（按需） | turn 边界/失败/设置重扫刷新；live 不变；冻结 PATH 新目录限制已说明 |
| ZERO_CONFIG_E2E | PASS | 无 `[browser]`、无 wrapper、无注入、无自定义 executable：真实 OS 发现 → 自动启动 CFT → 原生工具填表 POST 成功（服务端记录 + DOM） |
| DEFAULT_FAILURE_REAL | PASS | 配置 edge 缺失：工具仍暴露、默认 navigate 返回含候选结构化错误、不隐式替换、显式 chrome 成功完成真实页面 POST |
| REAL_BROWSER_REGRESSION | PASS | R1-A 12/12 真实 CFT 验收回归通过；macOS 真发现测试通过 |
| REAL_PROVIDER | PASS | 候选 release 二进制完成零配置与默认失败真实 Provider 任务 |
| DESKTOP_REAL | PASS | 真实 Electron 渲染与行为验收通过，0 浏览器进程 |
| REGRESSION | PASS | fmt/check/workspace clippy/workspace tests/tools/app/arch 通过 |
| LOCAL_COMMIT | PASS | 实现 `d1db043a` + 文案收口 `0af443ad` |
| LOCAL_MAIN_INTEGRATION | PASS（见 integration.md） | 本地 main fast-forward，未 push/tag/release |
| CLEANUP | PASS（见 integration.md） | 专项 Worktree/分支与临时资源清理 |
| R1B_OVERALL_CLOSURE | PASS（当前可执行范围） | Windows/Linux 实机与未知协议探测明确留给 R2/R4，未冒充通过 |