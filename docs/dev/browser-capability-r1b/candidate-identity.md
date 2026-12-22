# R1-B 候选身份、预设与信任

## 事实字段

| 字段 | 含义 | 不承担的结论 |
| --- | --- | --- |
| `id` | `preset-or-unknown:path-hash`；稳定区分不同路径/安装 | 不等于协议已验证 |
| `product: Option<BrowserProduct>` | 仅当前原生可驱动的 4 产品族（Chrome/Edge/Chromium/Safari）；CFT 映射 Chrome 族 | 未枚举浏览器可为 None，不新增 enum |
| `display_name/channel/version` | 展示；已知预设使用预设名，不随系统语言变化机械身份 | 名称不是信任依据 |
| `executable/application_path` | 规范化 executable、bundle/.app/desktop 路径 | 路径存在不等于可启动/协议兼容 |
| `origin` | LaunchServices / SystemApplication / UserApplication / StandardInstall / DesktopEntry / Registry / AppPath / Flatpak / Snap / Path | 来源只是信任输入之一 |
| `protocol_hint` | Cdp / WebDriver / Unknown；元数据提示 | 绝不作为兼容性声明 |
| `trust` | Registered / StandardInstall / Unverified；来源与预设综合 | 不是权限系统，不授予执行权 |
| `status` | Candidate / Invalid / Unsupported + `reason` | 未验证不显示为已验证可用 |
| `is_os_default` | 与系统默认 handler/desktop id/ProgId 匹配 | Safari 系统默认不自动成为 CDP 默认 |
| `auto_eligible` | 受支持、非 Safari、信任合格、可执行有效 | PATH/未知/未信任永不自动默认 |
| `identity_fingerprint` | canonical path + version + size + mtime 的稳定哈希 | 升级/替换后变化；R2 可用于验证缓存失效 |

## 去重与多版本

- 去重键为 canonical executable/application path（不是显示名/BrowserProduct）；同一路径在 LaunchServices + 标准目录/PATH 重复出现只保留最可信/高优先来源（真实 CFT 在 `/Applications` 经 LS+标准目录合并为一条 LaunchServices 候选）。
- 不同路径的同一产品（例如 `/Applications/Google Chrome for Testing.app` 与 dogfood 路径 CFT）保留为不同候选（id 不同）；不同渠道/版本（Chrome stable/beta/canary/CFT）也不合并。
- 显示名本地化变化不改变 id/product/selection；测试覆盖 `谷歌浏览器` vs `Google Chrome`。

## 预设表（数据表，不扩 enum）

- Chrome stable (`com.google.Chrome`), beta, canary, Chrome for Testing (`com.google.chrome.for.testing`), Edge stable/beta/dev/canary, Chromium (`org.chromium.Chromium`), Safari (`com.apple.Safari`)：已有 CdpBackend/WebDriverBackend 驱动。
- Brave（Cdp 提示，Unsupported）、Firefox（Unknown/Unsupported）、ego lite（Unknown/Unsupported，保持 Skill）仅被列出，不伪造原生支持。
- 未知 HTTP/HTTPS handler 需要浏览器名称特征或 Chromium framework hint 才列为 Unsupported Unknown；iTerm/Downie/ima/cmux/DoubaoWork helper 及 `/Contents/Helpers/` 过滤。
- Safari launcher = `/usr/bin/safaridriver` 静态候选 + 需 Safari app 存在；Remote Automation 设置不可读，状态显示 caveat，auto=false。

## 信任边界

- Registered：LaunchServices / 标准 app 目录 / 系统注册表 / 系统包；StandardInstall：标准安装位置；两者中已知预设且可执行有效的非 Safari 产品可参与自动默认。
- Unverified：PATH、用户级 desktop、HKCU 注册等，仅供显式/配置目标使用（显式/配置选择仍经权限 Authority）；未信任发现不会自动执行。
- 真实 CFT 是 adhoc 签名，本阶段按已知预设 + LaunchServices 注册 + 标准/用户目录执行权限校验作为合格候选；未做 TeamIdentifier/代码签名强验证（留 R2/R4）；如果未来要求强签名信任，可在同字段上收紧，不影响数据模型。