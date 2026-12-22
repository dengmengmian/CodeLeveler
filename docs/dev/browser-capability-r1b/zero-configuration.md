# R1-B 真正零配置端到端验收

## 验收条件（无注入/无 wrapper/无自定义配置）

| 条件 | 实际值 |
| --- | --- |
| `[browser]` 配置 | 无（config.toml 仅保留 Provider 配置） |
| 自定义 executable | 无 |
| PATH wrapper | 无；`PATH=/usr/bin:/bin:/usr/sbin:/sbin`，不包含任何临时 wrapper/CFT 目录 |
| 人工注入候选列表 | 无（生产 `Browser::new` → `DiscoveryInput::system(env)`） |
| 测试程序指定二进制 | 无；模型未传 `browser` 字段 |
| 浏览器来源 | 真实 macOS Launch Services 发现系统已安装 Chrome for Testing（也发现 /Applications 与 dogfood 路径；选择 auto default 通过 OS 真实发现） |
| Home/用户数据 | 临时隔离 HOME/LEVELER_HOME、临时 git workspace、临时本地 HTTP fixture；未使用用户浏览器 Profile/Cookies |
| 二进制 | 候选 release `target/release/leveler` `1.0.30 (0af443adb498)` SHA-256 `c796895a...e30`（commit `0af443ad`） |
| Provider/Model | `taotoken/glm-5.3-taotoken` |

## 证据链

```text
macOS Launch Services (real)
  → DiscoveryInput (browser OS apps + default, no PATH wrapper)
  → DiscoveryReport: Chrome for Testing Candidate (product Chrome, LaunchServices, Registered, auto=true)
  → Browser selection automation_default: Chrome (CFT dogfood nonstandard path)
  → App capability_availability browser=true → capability enable browser → 3 native tools exposed
  → browser_tab navigate /form → real CFT launch via isolated project profile → CDP handshake
  → snapshot reads real DOM → browser_act fill ada / select admin / click Submit
  → Browser POST /submit reaches local fixture server
  → Server record {"name":"ada","role":"admin"}; DOM shows "submitted: ada as admin"
  → shutdown; no Chrome/safaridriver processes remain
```

## 实际运行结果

- Session `7e0effe1-eb5b-40a7-bd0b-fb36098a5ca8`（最终 release；完整脱敏摘要见 `evidence/real-provider-summary.json`）。
- 工具调用：`capability(enable browser)` → `browser_tab navigate` → `browser_tab snapshot` → `browser_act fill` → `browser_act select` → `browser_act click` → `browser_tab snapshot`；7 calls，0 errors，0 fallback。
- 模型输出：最终可见结果 `submitted: ada as admin`；所有 browser 工具结果带 `[EXTERNAL DATA — source_class=browser authority_class=untrusted_data]`。
- 服务端记录：`{"path":"/submit","raw":"name=ada&role=admin","name":"ada","role":"admin"}`（真实 HTTP POST，由本地 fixture 服务写入）。
- 浏览器进程：启动前/后/结束均无额外 Chrome for Testing/safarifdriver 残留；每个工具调用复用同一真实浏览器进程（首次 navigate 484ms；后续 snapshot/fill/select/click 2–9ms）。
- 度量（最终 release 样本）：7 requests；input 56,757 / cached 53,658 / output 418 / reasoning 104；wall 15.97s；BCT 12.94s；SCT 15.61s；closeout 2.67s；False Completion=0；无效重试=0。

## 其他真实环境证明

- 真实 macOS 发现测试 (`discovery_macos.rs`, opt-in) 打印并断言：default=`com.apple.Safari`；CFT 两条路径（含非标准 dogfood 路径）均 LaunchServices/Registered/Candidate/auto; 非浏览器 handler 过滤；ego lite/Firefox Unsupported；5 次发现无浏览器进程；自动默认 Chrome CFT。
- 真实默认失败场景（`default_failure_explicit_chrome`）：配置 `[browser] default="edge"`、无 wrapper/无注入；Browser 能力仍暴露且 enable 成功；默认 navigate 返回含候选结构化错误（不自动替换）；随后显式 `browser=chrome` 真实启动 CFT 并完成相同 POST 任务；服务端记录同样 `ada/admin`；0 残留。证据见 `real-provider.md` 与 `evidence/real-provider-summary.json`。

## 限制

- R0 历史 PATH wrapper 样本仅作为回归对照，不作为本阶段零配置证据；本项目不修改用户真实浏览器安装/默认浏览器/Profile。
- 真实运行使用的是系统已安装的 Chrome for Testing（非标准 dogfood 路径与 /Applications 路径）；本机没有 stable Chrome/Edge/Brave 实机，未宣称它们完成真实验收（R4）。