# R1-B 真实浏览器与 OS 发现验收

## 1. macOS Launch Services 真实发现

测试：`LEVELER_BROWSER_DISCOVERY_ACCEPTANCE=1 cargo test -p leveler-browser --test discovery_macos -- --ignored --nocapture`（最终 candidate commit `0af443ad`，日志 `evidence/discovery-macos.log`）。

观察结果：
- Default handler：`com.apple.Safari`（Safari candidate，is_os_default=true，auto_eligible=false）。
- Google Chrome for Testing 159.0.8154.112：
  - `/Users/mengmian/Develop/app/dengmengmian/dogfood/.local/harnesses/browser/chrome-mac-arm64/Google Chrome for Testing.app`（**非标准路径，经 LaunchServices 发现**；id `chrome-for-testing:6b400d65`，Registered，Candidate，auto=true）。
  - `/Applications/Google Chrome for Testing.app`（id `chrome-for-testing:dd44fdab`，Registered，Candidate，auto=true）。
  - 两者不同路径未错误合并；最终 auto default 选中 dogfood 非标准候选（Chrome 产品）。
- Chromium：`/opt/homebrew/bin/chromium`（PATH，Unverified，auto=false；静态只看到 wrapper 文件本身，未执行 → 不冒充已验证/可用）。
- ego lite 0.6.5.39：LaunchServices，Unsupported，product None，原因 Skill 边界。
- Firefox Developer Edition 139.0：LaunchServices，Unsupported，product None，原因原生协议不支持。
- 非浏览器 handler 被过滤：iTerm2、Downie 4、ima.copilot、cmux、DoubaoWork Browser helper 不在列表。
- 进程变化：发现前后 Chrome for Testing/safaridriver 进程计数均为 0；5 次 discovery 扫描无新进程。
- 自动默认选择：`Chrome` / `Google Chrome for Testing` / CdpBackend（无 PATH wrapper、无配置）。

## 2. 真实 Chrome for Testing 回归（R1-A 兼容）

R1-A 的 12 个真实浏览器验收测试在最终 R1-B 源码上再次通过（`evidence/real-browser-acceptance.log`）：点击、表单、导航状态、localhost、公网、多 Tab、截图、Console/PageErrors/Network、取消、强杀断线、关闭零残留、metadata 防护；取消后会话可复用约 15ms。

## 3. 零配置与默认失败真实任务

- 零配置真实 POST 表单任务（无 wrapper/无配置/无注入）通过：服务端记录 `name=ada&role=admin`，DOM `submitted: ada as admin`，0 错误、0 残留。
- 默认配置 edge 失败但真实 CFT 可用：工具仍暴露、默认返回含候选结构化错误、无隐式替换、显式 chrome 成功完成 POST；见 `real-provider.md` / `zero-configuration.md`。

## 4. 未验证

- Windows/Linux 真实 OS 发现：DEFERRED（仅安全解析器 fixtures 与 host 编译；无实机，未以 fixture 代替真机）。
- Safari 真实 WebDriver 启动、Brave/stable Chrome/Edge 真机：未在本次主机执行；只发现候选/保持协议边界，R4。
- 强制 SIGKILL 宿主清理限制、TUI/Server 全链路见 R1-A 记录，R1-B 未扩展到无关路径。