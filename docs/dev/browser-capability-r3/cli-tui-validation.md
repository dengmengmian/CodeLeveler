# CLI 与 TUI 真实验收

## CLI（`evidence/cli/cli-acceptance.json`，PASS）

最终 release 二进制上执行 11 步真实 CLI 验收（隔离 HOME/LEVELER_HOME）：

| 步骤 | 验证点 | 结果 |
| --- | --- | --- |
| create | `browser profiles create --name CliPersonal --browser chrome --mode headless --kind persistent --json`；稳定 id、kind | PASS |
| list_and_show | list JSON 包含新环境；show id/JSON 显示 `state=closed`；人类输出含名称 | PASS |
| update | `--name CliPersonalQA --mode headed` id 不变；更新 mode/agent-accessible false/true | PASS |
| set_default_and_ephemeral_mode | profiles.toml 写入 default id 与 ephemeral_mode；切回 ephemeral/headless | PASS |
| open_headless | 真正启动并清理；stdout `Headless browser opened and closed cleanly`；data 目录保留；0 进程 | PASS |
| open_headed_and_close | 后台启动真实 headed 窗口（命令无 `--headless=new`）；占用状态 in_use/busy；SIGINT 优雅关闭 exit 0，0 进程 | PASS |
| remove_config_keeps_data | remove 后列表不含该环境，data 目录仍在 | PASS |
| delete_removed_data_optional | 已移除配置的 id 仍可按受管理数据记录执行 `delete-data --confirm`，data 删除 | PASS |
| delete_data_requires_confirm | 未带 `--confirm` exit 2 且 data 保留；带 `--confirm` exit 0 删除 data、保留配置与 owner marker | PASS |
| legacy_enable_in_place | 合成 `<home>/state/projects/-r3-cli-legacy` 被检测；`enable-legacy --project -r3-cli-legacy --name "Cli Legacy"` 成功（支持以 `-` 开头 key）；原 LegacyFixture 内容保持不变；列表显示 legacy 类型 | PASS |
| cleanup_cli_profiles | 移除所有测试配置，0 浏览器进程 | PASS |

另外真实 Provider P10 使用 CLI `profiles open --headed` 持锁 + 另一 CLI `run` 进程 Agent 收到 ProfileBusy（exit 75 跨进程 / 页面请求 0 / 已有实例存活）。CLI help 已包含所有子命令说明。

## TUI（真实 PTY + 真实 Provider）

证据：`evidence/tui/tui-acceptance.json`、`tui-screen.txt`、`tui-screen-tail.txt`。

- 最终 release 二进制在真实 PTY（140x50）启动 `leveler tui --auto-approve --in-process --permission full-access --model taotoken/glm-5.3-taotoken`，真实 Provider 完成 `/form` 填 `tuiada` 点击 Save；服务端收到恰 1 次 POST，页面显示 `SAVED`。
- 屏幕保留紧凑工具行与结果：`browser` 工具调用可见、最终回答含 SAVED，无重复 Environment/内部日志噪音（`browser_enable_count=0`）；真实 PTY 退出后 0 浏览器残留。
- TUI 未新增独立 Profile 管理页（管理入口在 Desktop/CLI），符合“不重复渲染完整 Profile 数据、保持简洁”；工具错误（ProfileBusy/断开/unknown outcome）沿用现有工具行与展开预览展示，相关渲染由现有 `tool_cell`/activity 测试及本次真实任务覆盖。TUI 的 Esc 中断并晋升下一轮由 reducer 测试覆盖（见 [regression.md](regression.md)）。

未做：TUI 中独立的图形化环境选择器；任务环境通过 Host-issued id（用户把 `leveler browser profiles list` 的 id 告诉 Agent，由 `browser_tab.environment` 选择）与默认环境设置实现。
