# Headless / Headed 与模式边界

| 组合 | 实际行为 | 证据 |
| --- | --- | --- |
| Temporary + Headless | 启动命令包含 `--headless=new`；关闭后清理临时数据 | `r3c_four_mode_combinations_use_real_launch_flags_and_clean_up` |
| Temporary + Headed | 启动命令**不含** `--headless=new`；真实窗口出现/可见；关闭后清理 | 同上 |
| Persistent + Headless | 真实 headless flag；Profile 数据保留 | 同上 |
| Persistent + Headed | 真实 headed 窗口；Profile 数据保留 | 同上 + Desktop headed open/close + CLI headed open |
| Headed 登录 → Headless 复用 | 10 轮真实循环登录、优雅关闭、headless 读取 `/who` 与 LS/IDB | `r3c_persistent_cookie_...` |
| Headless 登录 → Headed 复用 | 10 轮反向切换 | 同上 |
| 模式切换 | 复用实例时切换模式需要显式 restart（`open_environment(..., allow_restart=true)`）；否则 `Conflict`；不静默重启 | `r3c_manual_open...` |
| P08 真实 Provider | 新建 headed Profile → Agent 登录（main 命令无 headless flag）→ CLI 更新 mode 为 headless → 新进程 Agent `/who` 仍为 acctA 且 `--headless=new` | `evidence/provider/P08.json` |
| Linux 无显示 | Headed 且无 DISPLAY/WAYLAND_DISPLAY 返回 `Unsupported`，不静默降级 | cdp 单测/实现 |
| Safari | 能力协商仅 Headed；配置 Safari+Headless 被拒绝；真实 Safari 执行未验证（R4） | `browser_profiles` 校验/单测 |

注意：Browser 内部会自行控制窗口/最小化等；模式参数只决定启动参数，不伪造模式能力。Headless/Headed 切换沿用同一 Profile 数据目录但不恢复旧页面/Ref。
