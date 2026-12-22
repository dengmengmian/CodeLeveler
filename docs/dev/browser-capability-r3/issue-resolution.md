# 缺陷关闭台账

## 本轮发现并关闭

| ID | 问题 | 根因/影响 | 修复 | 验证 |
| --- | --- | --- | --- | --- |
| R3-I-01 | 单一 Live Browser/共享 project Profile 被所有 Session/子 Agent 共用；父子共享 active tab、cookie/进程 | 单实例模型无法隔离取消/崩溃/登录态（R3-A 审计） | 方案 D：per-scope ephemeral + per-env Instance + Session/Tab ownership + Host persistent environments | r3b 6/6、P03/P04/P05/P09/R38、性能/内存 |
| R3-I-02 | 父/子/兄弟 scope 未独立（子继承父 Browser scope） | `ToolContext.session_scope` 未区分 Agent 身份 | `browser_scope` + `with_agent_id` `session:agent:<id>` + 子结束 cleanup | r3b parent/child/sibling；P04/P05 |
| R3-I-03 | 持久 Profile 无命名管理、无临时/持久与 Headless/Headed 组合、无 OS 锁/跨进程 ProfileBusy 流程 | R3-B0 仅单 profile.lock + legacy | `browser_profiles.rs` Host 配置、managed 目录/marker、per-env `ProfileLock`、CLI/Desktop/环境模式 | r3c 5/5、P06–P10、CLI/Desktop acceptance |
| R3-I-04 | 网页动作取消/断线/崩溃只报告 cancelled，未知副作用可能被重试重复提交 | 工具无派发前后语义 | effectful 取消分支 `not_sent`/`unknown`，成功 act `dispatched`，不自动重放 | r3d_side_effect; P12/P13 |
| R3-I-05 | Host SIGKILL 后 Chrome 孤儿进程占用 Profile | Drop 不运行 | Unix orphan guard pipe → killpg + disarm；启动只清 marked/unlocked stale ephemeral；OS flock 释放 | r3d orphan/cross-process tests |
| R3-I-06 | 环境选择与授权恢复可能静默切换/丢失 | R3-A/B0 只恢复 capability 激活，无环境选择 | durable selection JSON + 重新校验存在/授权/绑定/占用；失败不静默回落 | r3d selection test；P11；r3b0 capability-resume |
| R3-I-07 | **并发 Popup 归属竞态**（本轮 R3-B0 回归实跑发现） | `adopt_new_tabs` 返回最后插入 tab；并发点击时后一个 reconcile 无新增 → `new_tab=None` | `ec61cb2c`：按 clicked tab 的 opener + before_tabs 过滤；新增 `concurrent_clicks_return_each_openers_popup` | Red 单测先失败；Green 112 lib + R3-B0 8/8 + P15 |
| R3-I-08 | CLI 旧版 project key 以 `-` 开头无法传参；缺 `profiles update`/legacy `--name` | clap 将 `-` 值视为 flag；管理命令不完整 | `allow_hyphen_values` + `update` 子命令 + `--name` 转发 | `browser_profile_command_tests`（先红后绿）；CLI acceptance |
| R3-I-09 | 无 Desktop 环境管理 UI / CLI 删除语义混淆 | R2 仅有候选浏览器设置 | 环境区域、二次确认、独立 remove/delete-data、legacy 提示与启用 | Electron acceptance + 截图 + CLI 11 步 |
| R3-I-10 | 新版工具结果未在工具描述声明“dispatch 不等于业务完成” | 模型可能把成功 act 当完成 | description/结果文本显式 `effect: dispatched ... not confirmed`；metadata `outcome` | tool 单元/side-effect/P13 |
| R3-I-11 | CLI/SDK 移除未用测试 helper/空行/无效导出等清理 | 开发残留 | 删除 `browser_profiles_prepare_test`、空 blank line、无效 `BrowserScope` export 等 | `cargo fmt/check/clippy`、workspace gate |

## 保持关闭（R3-B0）

同 Session capability 激活首个 Provider 请求恢复、Cookie 优雅关闭 20 轮、window.open 20 轮、popup ownership、Snapshot generation、Server capability 投射、同 Profile 冲突保护均通过最终候选回归（见 [regression.md](regression.md)）。

## 仍未关闭/范围外

| ID | 项 | 状态/说明 |
| --- | --- | --- |
| R3-R-01 | 真实独立 Brave/Edge 产品（P18/R45 第三方产品） | 本机未安装 → NOT_TESTED；开放候选通用路径以中性 wrapper/manual CFT 验证（PARTIAL） |
| R3-R-02 | Safari 真机自动化与不支持模式 | 未修改用户 Safari 设置；Safari 仍需 opt-in/Remote Automation 且仅 Headed；真机执行 NOT_TESTED（R4） |
| R3-R-03 | Windows/Linux 真机浏览器 + Host SIGKILL 行为 | macOS 已测；Windows/Linux 真机 DEFERRED（R4）；Unix orphan guard 不跨平台，Windows 依赖既有 JobObject |
| R3-R-04 | Server 多租户隔离 | 按设计单租户；多租户需独立 Server/home；不提供跨租户授权框架 |
| R3-R-05 | 模型把 `environment` 传给 `browser_act` 的契约摩擦（P03/P20 各 1 次） | 严格 schema 拒绝并纠正；后续可考虑在描述中提示仅 `browser_tab` 支持（未改本轮契约） |
| R3-R-06 | Host 异常退出后遗留的非 Leveler 锁/未知目录 | 不自动删除未知目录/不接管未知浏览器；仅 OS 锁/标记路径受控清理 |
| R3-R-07 | 真实外部网站登录/MFA/CAPTCHA | 使用合成站验证；真实外部认证未测（避免操作真实账号/凭据） |
