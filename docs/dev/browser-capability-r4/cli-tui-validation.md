# CLI 与 TUI 真实验收（最终候选）

## 1. CLI（`evidence/cli/cli-acceptance.json`，13 步全 PASS）

最终 release 二进制、隔离 HOME/LEVELER_HOME/repo；记录每步 rc/stdout/JSON：

| 步骤 | 验证点 | 结果 |
| --- | --- | --- |
| zero_config_list | `browser list --json`：有效默认 chrome/CFT；发现 6 候选含 Safari auto=false、ego/Firefox unsupported；发现过程 0 浏览器进程 | PASS（100ms 级；CLI perf 表） |
| rescan | `browser rescan --json` 成功，有效默认 chrome | PASS |
| create | 创建 CliPersonal/persistent/headless、CliBusiness/persistent/headed；`--browser /Applications/...path` 被拒绝非 0 | PASS |
| list_and_show | list JSON 两 profile；show id/state closed | PASS |
| update | 改名 CliPersonal→CliPersonalQA、mode headed、agent-accessible false/true，id 保持 | PASS |
| default_and_ephemeral_mode | set-default profile id 写入并 list 显示；ephemeral-mode headed 显示；恢复 ephemeral/headless | PASS |
| open_headless | 真实启动验证并清理；stdout headless opened/closed；data 目录保留；0 进程 | PASS |
| open_headed_and_close | 后台真实 headed 打开；show state busy/owner；第二进程 open 同 profile exit 75 busy；SIGINT 后 rc0、0 进程、data 保留 | PASS |
| remove_config_keeps_data | remove 后 list 不含；data 与 owner marker 保留；已移除 id 可 delete-data | PASS |
| delete_data_requires_confirm | 无 --confirm exit 2、data 仍在；带确认 exit 0、data 删除、配置保留；show 仍返回同 id/data_present=false | PASS |
| legacy_enable_in_place | 合成 `state/projects/-work-demo-r4clitest` 被列出 candidate；enable-legacy --browser chrome 创建 legacy profile；原 LegacyFixture 字节不变 | PASS |
| error_exits | 无 show 不存在 id 非0；path browser 创建非0；busy rc75；无确认 delete rc2 | PASS |
| cleanup | 移除测试环境配置；0 浏览器进程 | PASS |

## 2. TUI 真实 PTY（`evidence/tui/tui-acceptance.json`，12/12 PASS）

最终 release 二进制在真实 PTY（140x50）启动 `leveler tui --in-process --auto-approve --permission full-access --model taotoken/glm-5.3-taotoken`；真实 GLM Provider + 真实 CFT；本地合成站。逐项 check 全 PASS：

| 检查 | 真实结果 |
| --- | --- |
| boot_pty / session_db | 真实二进制在 PTY 绘制帧、session DB 生成 |
| tui_env_login | 使用 TuiEnv 持久环境打开 `/login?account=acctA&marker=tuienv`；页面/服务端 valid_sessions 确认 acctA+tuienv |
| tui_env_second_turn | 同 TUI 会话第二 turn 同环境 `/who`，Cookie `r4_marker=tuienv`，screen acctA+tuienv |
| tui_long_and_narrow | 长填充文本任务到达 PAGE A；resize 64x22 无 panic/崩溃，布局正常；恢复 140x50 |
| tui_tool_error_truthful | 要求浏览器导航 `ftp://`；工具明确拒绝（only http/https），模型如实报告，无伪造 |
| tui_esc_queue_promotion | 运行中追加 `FOLLOW-UP-R4`（page-b），等待投递后按 Esc：当前执行被停止、已接受文本晋升为下一轮自动执行；屏幕出现 PAGE B + 停止标记；`/page-b` 服务器请求存在 |
| tui_esc_no_duplicate_submit | 取消/晋升期间 `tui-esc` mutation ≤1，无重复提交 |
| tui_new_session_switch | 输入 `/new` 后新 session id 产生并不同于旧 session |
| tui_sessions_view | `/sessions` 打开会话视图，可关闭；无新大面板/重设计 |
| tui_resume_old_session | 退出 TUI 后新 PTY 以 `--session <old>` 启动，继续同环境 `/who` 得到 acctA+tuienv（环境选择/登录恢复）；退出清理 0 浏览器进程 |
| cleanup_after_exit | 双 Ctrl+C 优雅退出后 0 残留浏览器进程；临时目录清理 |

说明：TUI 未新增独立图形化 Profile 管理页（管理入口在 Desktop/CLI，沿用既有设计）；环境通过 Host-issued id 选择；Esc 队列/steer 行为在真实 PTY 上验证，且确定性 reducer/Esc 测试仍在 workspace 门禁中。屏幕转储经脱敏在 `evidence/tui/tui-screen-after-esc.txt`。
