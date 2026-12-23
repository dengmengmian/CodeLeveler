# 实现清单与 TDD 证据

## 核心能力（commit `952a0aac`）

| 文件 | 变更 |
| --- | --- |
| `capabilities/leveler-browser/src/environment.rs`（新） | Mode/Kind/Binding/Environment/Status/Ref；managed profile 创建（0700/0600 owner marker、symlink 拒绝）；ephemeral/temporary 清理；stale ephemeral；`prepare_profile_dir`；版本比较；安全删除（不跟 symlink） |
| `capabilities/leveler-browser/src/session.rs` | HostRuntime/Instance/SessionRuntime/InstanceOwner；per-env start lock；lazy instance；ephemeral per scope；environment resolution/authorization/selection 持久化；open/close/cleanup/profile status；完整 operation `_in(environment)` 路径；Tab/Ref/Generation epoch；**并发 Popup 按 opener 归属**（`ec61cb2c`）；shutdown 并行清理 |
| `capabilities/leveler-browser/src/cdp.rs` | `launch_with_options`（profile/lock/mode/owner/sanitized lock metadata）；Headed 参数（省略 `--headless=new`）；Linux 无 DISPLAY/WAYLAND → Unsupported；`is_live` 检查子进程退出；Unix orphan guard 启动/解除 |
| `capabilities/leveler-browser/src/process.rs` | Unix orphan guard：宿主 SIGKILL 时关闭所属浏览器进程组；`disarm`；既有环境清理 |
| `capabilities/leveler-browser/src/types.rs` | Snapshot/ActionOutcome 增加可选 environment 投影 |
| `domains/coding/leveler-tools/src/tool.rs` | `ToolContext.browser_scope` + `with_browser_scope`/`browser_scope()` |
| `domains/coding/leveler-tools/src/tools/browser.rs` | 工具仍 3 个；`environment` 可选参数与路径拒绝；ProfileBusy/断开/取消结果语义；`describe_act` 声明 `dispatched`；effectful/read-only 取消分支；metadata outcome |
| `domains/coding/leveler-agent/src/executor.rs` / `coding/factory.rs` | `ScopeCleanup` 回调（不引入 Browser 类型）；`with_agent_id` 设置子 Agent browser_scope；工厂透传 |
| `domains/coding/leveler-agent/src/executor/handlers.rs` | 子 Agent 结束后清理其 browser scope |
| `products/codeleveler/leveler-app/src/browser_profiles.rs`（新） | profiles.toml schema/校验/编辑（config_edit）；稳定 ID；绑定解析；路径构建；legacy 候选/校验；版本记录；锁探针；remove/delete-data（quarantine、symlink 拒绝、legacy 保护）；view 投影；6 单测 |
| `products/codeleveler/leveler-app/src/lib.rs` | hosted Browser 构建 `BrowserHostConfig`、版本 observer、reload hot-sync、ExecutorFactory browser_scope_cleanup |
| `products/codeleveler/leveler-app/src/session.rs` | 删除 Session 时 close browser session |

## CLI / Desktop（commit `21d82a97`）

- `browser_cmd.rs` / `cli.rs`：`browser profiles list/create/show/update/set-default/set-ephemeral-mode/open/close/remove/delete-data/enable-legacy`；`--json`；Busy=75、确认缺失=2、NotFound=3；`enable-legacy` 支持以 `-` 开头的 project key 与 `--name`。
- `desktop_browser.rs` / `desktop_bridge.rs`：profile 视图/创建/更新/删除/删数据/打开/关闭/默认/临时模式/legacy；daemon 始终 shutdown 清理；刷新配置热应用。
- `desktop/src/main.cjs` preload/renderer/styles：Browser settings 新增「Agent 与浏览器环境」区域；默认环境、临时模式、环境列表（状态/占用/绑定/数据）、创建/编辑/打开/关闭/设默认/移除配置/删除数据二次确认、legacy 候选启用、双语、键盘/焦点/溢出；IPC 参数严格校验。
- 新验收脚本：`desktop/scripts/r3-browser-environments.mjs`、`r3-browser-conflict.mjs`。

## TDD Red → Green 证据

1. **并发 Popup 归属竞态（真实失败 + 单测）**
   - 真实失败：`r3b0_window_open_popups_and_observation`（R3-B0 回归在最终候选中实跑）于 line 721 `second popup tab` panic；并发点击两 tab 时第二个 `act(...).new_tab` 为 `None`。
   - 根因：`adopt_new_tabs` 返回最后插入的 tab；第一个 click 的 reconcile 一次插入两个 popup，第二个 click reconcile 无新增 → None。
   - Red 单测：`session::tests::concurrent_clicks_return_each_openers_popup` 在修复前失败 `left: None, right: Some(TabId("p1"))`（`cargo test -p leveler-browser --lib`）。
   - Green：`ec61cb2c` 按 clicked tab opener + `before_tabs` 集合归属；单测 + 全 112 lib tests + R3-B0 8/8 通过。
2. **CLI legacy project key 解析**
   - 新 clap 解析单测先红：`--project -demo` 被当作 flag；修复 `allow_hyphen_values = true` 后绿（`browser_profile_command_tests`）。
3. 其余行为测试：r3b/r3c/r3d/side-effect 真实浏览器集成测试、`browser_profiles` 6 单测、browser tool 单元测试、schema/surface 契约测试。

## 关键安全/正确性不变量

- 无路径参数进入模型工具（`environment_id_valid` 拒绝空/超长/`/`/`\`/`..`/控制字符，只允许 ASCII 字母数字 `-_ .`）。
- 不跟随 symlink 删除/创建；持久环境 root 为 real dir。
- Profile 锁由 OS flock 裁决；诊断 metadata 非秘密且消毒。
- 不自动清理 persistent/legacy/未知目录；仅 ephemeral/temporary 受控清理。
- Side-effect 未知结果结构化、不自动重放；取消一个 scope 只影响该调用/资源。
