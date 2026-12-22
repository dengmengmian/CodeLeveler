# R2 候选身份、稳定 ID 与指纹

## 模型

保留 `BrowserProduct` 四个内置产品枚举（兼容旧配置与工具参数），新增开放候选：

- `DiscoveredBrowser.product: Option<BrowserProduct>`；`BrowserCandidate.product: Option<BrowserProduct>`。
- 未枚举但具有可靠 Chromium 元数据（macOS framework 布局/资源文件，或 Linux/Windows `icudtl.dat` + `resources.pak` / snapshot）的浏览器成为 `Candidate`，`product=None`，`protocol_hint=Cdp`，由通用 CDP 验证确认。
- 手动 `[[browser.custom]]` 合并为 `CandidateOrigin::Manual`，与自动发现共用同一 `DiscoveryReport`、`Launcher`、验证与 Backend；同一可执行路径若已被自动发现为可用 Candidate，则记录 `manual_aliases` 去重并可按手动 ID 解析；若自动发现为 Unsupported/Invalid，允许手动显式覆盖（不删除自动条目，不修改 Skill/CUA）。

## 字段与辨别

| 事实 | 字段/来源 | 不承担 |
| --- | --- | --- |
| 内部稳定 ID | 自动：`<preset|unknown|manual>:<canonical-path-hash>`；手动：用户/Desktop 生成配置 id；PATH：`path-<product>-<hash>` | 不是协议已验证 |
| 显示名 | 预设显示名或 Info.plist/Desktop 名称 | 不作为身份或信任 |
| 产品预设 | 数据表 `PRESETS`（Chrome/Edge/Chromium/Safari 及兼容提示）；Bundle ID 是强身份 | 同名/同路径不再回退冒充产品 |
| 安装来源 | `CandidateOrigin`（LaunchServices/Registry/DesktopEntry/Path/Manual…） | 来源只是信任输入 |
| 平台身份 | macOS Security.framework 静态代码签名（identifier/team/flags/ad-hoc）；Linux 系统路径+root owner+非组/其他可写；Windows 现存来源/路径判定（Authenticode 未实现） | 签名有效 ≠ 协议兼容 |
| 程序指纹 | `fingerprint(executable/app path + version + size+mtime+ctime+ino + signature state/id/publisher)` | 不执行程序 |
| 信任 | `IdentityTrust { signature,publisher,identifier,bundle_id,source,auto_trusted,reason }` | 不是权限 |
| 验证事实 | `VerificationFact { candidate_id, fingerprint, protocol, version, capabilities, identity, verified_at_ms, via_live_session }` | 不代表进程仍存活 |

## 场景处理

- **同一浏览器多来源发现**：按 canonical executable/app path 去重，保留最佳 trust/origin。
- **同名不同浏览器**：Bundle ID 存在且未知时不按显示名/路径回退到已知预设；例：`com.evil.chrome` 显示 “Google Chrome” 不会成为 Chrome 产品候选。
- **同产品多安装位置/多版本**：不同路径保留不同候选 ID；产品选择仍取排名最佳；精确选择用候选 ID；真实 CFT 两处安装均保留。
- **升级/替换/重签/移动**：指纹变化；下次解析前重新计算指纹检测变更，失效验证缓存并要求重新验证；Bundle 移动改变 canonical 路径与 ID，已保存旧候选默认返回结构化不可用而非静默替换。
- **卸载/重装**：刷新后候选消失/重算指纹，验证状态失效；重装按新身份重新验证。
- **符号链接变化**：canonical 路径与文件元数据参与指纹；解析校验目标仍是可执行常规文件。
- **便携/手动路径**：配置保存绝对路径与可选 application 路径；用户选择应用或 executable；不保存脚本命令/参数。
- **用户保存的默认失效**：配置 `default` 为产品/自定义 ID/候选 ID；解析失败返回错误与可用候选，不静默改用其他浏览器。

## 真实候选示例

- Chrome for Testing `chrome-for-testing:6b400d65` / `chrome-for-testing:dd44fdab`（两处安装，均保留）。
- Brave Browser `brave:631b35fd`（隔离 HOME 的 `Applications` 自动发现；签名 valid publisher `KL8N8XSYF4`；product=None；auto-eligible）。
- 手动 ego lite `custom-ego`（显式覆盖预置 Unsupported，不自动选择）。
