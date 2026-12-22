# R2 Desktop 真实 Electron 验收

脚本：`products/codeleveler/desktop/scripts/r2-browser-settings.mjs`（真实 Electron + 真实 DesktopBridge + 真实 Runtime，隔离 LEVELER_HOME；provider 为 test-only SSE，仅避免调用真实模型；浏览器发现/启动/验证/配置均为真实产品路径）。

最近一次完整验收（最终 release `1.0.30 (e2b6cba175f2)` / SHA-256 `3acfae485…428e`；证据 `evidence/desktop-validation.log`、`r1b-desktop-validation.log`、`window-close.json` 与截图；此前记录保留其行为范围）：

| 场景 | 结果 | 证据 |
| --- | --- | --- |
| 打开设置/Agent 与技能 → Agent 浏览器；发现的浏览器列表 | PASS（CFT ×2、Safari、ego lite、Firefox；过滤非浏览器） | evidence/r2-browser-settings-zh.png |
| CFT “测试连接”真实隔离握手 | PASS（已验证 · 可使用；详情显示协议 cdp / Chrome/159… / 15 能力；临时进程 0 残留） | 同上 + desktop-validation.log |
| 手动添加 Slow Browser executable → 列表 → 取消测试 | PASS（配置写入 `[[browser.custom]]`；显示正在测试连接→取消测试→测试已取消，迟到结果忽略；子进程/临时 Profile 清理） | desktop-validation.log |
| 将手动候选设为默认 → 热生效提示 → 关闭/重开持久显示 | PASS（config default 写入 custom id；显示“无需重启 Runtime”；重开菜单显示 Slow Browser） | desktop-validation.log |
| 恢复自动默认并移除手动配置 | PASS（default 清除；custom 表移除；其他配置保留；exe 仍存在；toast 明确） | desktop-validation.log |
| 真实 Brave 手动添加（`/tmp/r2-brave-app/Brave Browser.app`）→ 测试连接 → 移除 | PASS（签名 valid/发布者 KL8N8XSYF4；协议 cdp Chrome/159.0.8154.113；15 能力 supported；移除后应用保留） | evidence/r2-real-manual-browser.png |
| 长文本/路径折叠、640px 窄窗无横向溢出 | PASS（doc/content/dialog overflow 0） | desktop-validation.log |
| 键盘焦点与 Enter 重新扫描；扫描不启动浏览器 | PASS（focus 保持/aria-label；进程计数不变） | desktop-validation.log |
| 中英文文案 | PASS（config lang="en"：Agent browser / Discovered browsers / Test connection / Add browser / Set as default；zh 默认） | evidence/r2-browser-settings-en.png |
| 空态（显式空 IPC payload 渲染分支） | PASS | evidence/r2-browser-settings-empty.png |
| 设置窗口/主窗口关闭时进行中测试生命周期 | PASS（独立脚本 `r2-browser-window-close.mjs`：关闭窗口后子进程死亡、临时 Profile 目录为空；无手动取消 IPC） | evidence/window-close.json |
| 原生系统对话框选择器 | 原生 open dialog 由 main.cjs `dialog.showOpenDialog` 提供；验收通过正式 IPC 传入真实路径验证解析/保存/去重/移除全链路，**未自动驱动系统原生对话框**（手动未覆盖项，已披露） | — |

## 真实 Brave 手动添加技术详情（实际输出）

`路径与技术信息 …/Brave Browser.app 签名 valid · 发布者 KL8N8XSYF4 · 信任 unverified · 协议提示 cdp · 协议 cdp Chrome/159.0.8154.113 · 能力 navigate, tabs, snapshot, click, fill, type, press, select, scroll, screenshot, console, page_errors, network, headless, shutdown`

（“信任 unverified”表示手动添加候选的发现来源不是自动来源、`auto_trusted=false`，并不表示签名无效；签名与发布者已真实读取并显示，手动选择与自动默认资格保持分离。）

## 补充

- 脚本可选以真实应用验证手动添加→测试连接→移除（`R2_MANUAL_BROWSER_APP`）；本轮以真实 Brave 应用验证通过。
- Desktop 使用最终候选二进制（`LEVELER_BINARY`）验证，不使用旧安装版 Runtime；R1-B 发现回归脚本同候选通过。
