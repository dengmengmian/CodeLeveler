# R1-B 工具暴露与默认失败（I-03）

## 事实与暴露条件

| 事实 | 权威 | 用途 |
| --- | --- | --- |
| Browser capability 是否可用 | App `capability_availability`：`browser.has_supported_candidate() || browser.live_product().is_some()` | 注册 Browser pack 与 catalog available |
| 是否存在受支持静态候选 | `DiscoveryReport.has_supported_candidate()`：任一 Candidate + product Some + launcher Some（含显式可用 PATH） | 决定工具面是否保留；不等同默认可用 |
| 默认目标是否可用 | Browser `resolve(None)` / `ensure_live` 选择逻辑 | default navigate 结果 |
| 显式产品是否可用 | `resolve_selection(Some(product))` | 模型显式参数结果 |
| 无候选原因 | `DiscoveryReport.unavailable_detail()` / `candidates_summary()` | capability `detail` 与错误文案 |
| 会话 live | `Browser::live_product()` / live process | 安装状态变化后已有 live 仍保持 capability |

- 无任何受支持候选时：`available_packs.browser=false`，Browser 工具不注册（不为报告错误而暴露大量无效工具）；`CapabilityDisclosure::with_unavailable` 写 `browser` detail：`no drivable native browser candidate (supported: ...; discovered: ...)`；外部 Skill/MCP 不会被算作 native browser。
- 存在受支持候选但默认配置不可用：pack 保持可用；模型 `capability(enable, browser)` 成功；默认 navigate 返回结构化错误：
  `browser backend unavailable: edge is configured as [browser].default, and not installed on this machine; candidates: supported: safari (Safari, requires Remote Automation), chrome (Google Chrome for Testing); discovered: ego lite [unsupported: ...], Firefox [unsupported: ...]`
  不静默替换、不自动切换；模型可显式指定仍可用的产品（真实 Provider 已验证 chrome）。
- 只有未知/不支持/无效候选（如 Firefox/ego lite/悬空 wrapper）：list 在 settings/capability detail 中可见；`has_supported_candidate` 为 false（仅 PATH 有效才 true），pack 不暴露；未知/不支持不自动执行。
- 已有 live session 但安装文件变化：`live_product().is_some()` 保持 capability 可用；`refresh_discovery` 不清理 live；默认请求继续使用 live；新 session/重建再按新发现。
- 发现刷新在 App compose（turn 边界）调用一次；resolve 失败时 Browser 内部刷新重试一次；不按每个工具调用重复扫描；Browser 工具数量保持 3 个，schema/描述不变（I-24 文案改为 host-neutral）。
- 模型可见错误中不包含完整私有路径；候选摘要包含产品/显示名/状态/原因/必要的 Safari Remote Automation caveat；不把 Safari 静态候选谎报为已握手可用。