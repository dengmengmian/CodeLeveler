# R1-A 真实浏览器验收

## 真实二进制与隔离条件

- 浏览器：Google Chrome for Testing `159.0.8154.112`，路径
  `/Users/mengmian/Develop/app/dengmengmian/dogfood/.local/harnesses/browser/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`（非标准路径；通过临时 `/tmp/leveler-r1a-bin.*/chromium` exec wrapper 进入冻结 PATH，不修改用户安装/默认浏览器）。
- Profile：每个验收测试使用独立的临时 `leveler-browser-acceptance-<pid>-<test>` 目录，测试结束断言删除；未连接用户真实 Chrome/Edge/Chromium Profile。
- 本地网页：测试内置 `LocalServer`（127.0.0.1 临时端口）；真实 Provider 使用临时 Python fixture server（127.0.0.1 临时端口）。
- 候选源码：`27fca3fb5313539481cce680f7a264fc5114cd69`，测试从该提交源码编译。

## 结果（12/12 PASS）

命令：

```text
LEVELER_BROWSER_ACCEPTANCE=chromium \
PATH="<temp chromium wrapper>:$PATH" \
cargo test -p leveler-browser --test acceptance -- --ignored --test-threads=1
```

| 场景 | 真实观察 |
| --- | --- |
| b1 click | DOM 从 idle 变 clicked，click 不误收养启动页 |
| b2 form | Fill + Select + Click 后文本变 `hello ada as admin` |
| b3 navigation/state | localStorage 经导航保留；旧页 ref 在 B 页 stale |
| localhost | 本地服务页面 snapshot 可见 |
| public internet | example.com 可访问（测试依赖真实网络，受环境网络影响） |
| tabs | new_tab/list/close_tab 真机通过 |
| screenshot | 返回有效 PNG（base64 解码签名正确） |
| inspect | console log/error、pageerror `uncaught page error`、network `/missing-endpoint` 真机可见 |
| cancellation | 挂起导航 300ms 取消结束；session 约 20ms 后可复用；无浏览器退出 |
| crash/disconnect | 外部按 owned profile 标记 kill 真实 Chrome；`status()` 返回 Disconnected，后续 navigate 重建 Live |
| shutdown cleanup | 进程从 10 → 0，无关 Decoy 仍存活 |
| metadata guard | 字面 `169.254.169.254` Denied；点击 metadata 链接 Denied 并重置；本地 302→metadata Denied；随后 localhost 正常 |

原始脱敏输出见 `evidence/real-browser-acceptance.log`；TDD 失败与修复见 `evidence/red-green.txt`。

## 进程与资源回收

- 真实流程验证：测试前后按临时 Profile/进程组确认浏览器及其 renderer/GPU/utility 后代全部消失，无关进程保持存活。
- 失败启动/取消/握手失败/超时的后代回收由 `cdp.rs`/`webdriver.rs` fixture 测试验证（fake 程序，不是真实浏览器替代真实验收）。
- 强杀（SIGKILL）宿主无法执行 Drop/异步清理；该限制已记录，正常 shutdown/取消/错误/退出路径均已验证。

## Safari 与跨平台

- Safari：仅静态候选验证和单测；未真实启动 Safari（避免触碰用户 Safari 设置/窗口），标记 NOT_TESTED。
- Windows/Linux：无实机运行；标记 DEFERRED。