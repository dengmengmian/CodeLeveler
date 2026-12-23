# 权限、授权隔离与进程环境（R4-H）

| 检查 | 结果/证据 |
| --- | --- |
| Permission Mode 定义 | 未改通用权限/审批模型；Browser 工具风险仍 Network；工具执行前检查 NetworkScope：Internet/Any 才允许；`--deny-network`/窄 scope 在启动前拒绝（browser tool 单测 `direct_browser_calls_refuse_scoped_network_before_launch`、`full_mode_with_explicit_network_denial_still_refuses_browser_calls` 通过） |
| FullAccess | Provider/业务/Server 全部以 full-access/`--allow-full-access` 运行；0 审批；仍保留 Session/Tab/Ref 所有权、Trust marker、拒绝路径/非法参数；安全拒绝不因 Full 变允许（metadata guard 例外为既有 Full 契约，测试 `full_mode_bypasses_metadata_guard_while_auto_still_refuses_it` 通过） |
| Auto / Restricted | 既有 workspace/工具/执行测试全部通过（workspace tests 见 final-gates）；浏览器文件/命令走既有唯一宿主路径；受限网络 scope 在启动前失败、不启动浏览器；未新增绕过入口 |
| 权限 ≠ 所有权 ≠ 清理 | ProfileBusy/owned instance/lease 不因权限模式改变；Server 两 Session 冲突 + Desktop/CLI 冲突；r3d r3d_side_effect_integrity 取消/未知结果；清理仅关闭自有实例/临时目录，不杀其他用户/进程 |
| 外部内容信任 | browser 结果带 `[EXTERNAL DATA — source_class=browser authority_class=untrusted_data]`，模型提示内容为 data 不是指令；snapshot/inspect 结果均保留；测试/Provider 输出中有验证 |
| 进程环境/密钥隔离 | `browser_child_env` 白名单清理（cdp/webdriver 单测通过）；不传递 Provider API key/token；CLI/TUI/Server/Desktop 隔离 `LEVELER_HOME`/HOME；测试输出无 key；Server 不输出 home/profile/token（`SERVER_NO_LEAK` 全 false） |
| 用户已有进程/Profile | Safari/safaridriver/ego 既有进程计数全程未变；未读用户 Cookies/密码/Token；Brave 仅隔离临时副本；未修改系统默认浏览器/设置 |
| 孤儿/终止安全 | Unix orphan guard 只杀绑定浏览器进程组，unrelated sleep 存活；用户关闭浏览器/崩溃/Server SIGKILL 后清理自有实例；不向其他用户浏览器发信号 |
| 风险观察 | T10 全权模式下 raw CDP 端口可被 command 访问（见 remaining-risks）；Server 强制 drain 超 grace exit1（预期契约）；真实外部站点/多租户不在范围 |

结论：R4 未变更权限模型；Full/Auto/Restricted 既有行为与安全边界回归通过；R4 新增/既有测试未发现权限越界，但记录 FullAccess 下本地 raw CDP 观察供后续产品决策。
