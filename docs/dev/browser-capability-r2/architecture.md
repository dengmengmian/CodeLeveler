# R2 架构落地（Supp-C）

R2 没有新增第二套 Registry、Runtime、Router 或权限系统，全部在既有 Owner 上演进：

```text
OS Native Discovery (platform.rs, read-only)
  -> Browser Candidate (discover.rs: DiscoveredBrowser / BrowserCandidate)
  -> Identity / Trust Evaluation (platform.rs evaluate_signature + discover.rs evaluate_identity)
  -> Browser Selection (session.rs resolve_target / select_with_source)
  -> On-demand Verification & Capability Negotiation (verify.rs + session.rs probe_backend)
  -> Real Browser Session (session.rs Live + CdpBackend / WebDriverBackend)
```

| 层 | Owner | R2 改动 |
| --- | --- | --- |
| Runtime | 既有通用内核 | 未改；无浏览器专属语义 |
| Browser Capability | `capabilities/leveler-browser` | 开放候选选择、候选 ID 解析、身份/签名评估、验证缓存/单飞、能力协商与部分支持、手动浏览器合并、测试连接隔离 Profile、能力门控 |
| Host Authority | 既有 Authority/Permission Mode | 未新增权限系统；工具调用仍按既有 NetworkScope/PermissionProfile 与元数据守卫 |
| Product Composition | `products/codeleveler/leveler-app`、`leveler-cli`、`desktop` | 配置兼容 `[[browser.custom]]`、默认候选 ID、热配置应用、Desktop Bridge 测试连接/取消/手动增删、CLI `leveler browser list/rescan/test`、三工具薄适配 |
| Browser Tools | `domains/coding/leveler-tools/src/tools/browser.rs` | `browser_tab.browser` 接受内置产品或 Host 候选 ID；拒绝路径形选择；结果附真实浏览器身份；仍为三个工具 |
| External | CUA Driver / ego-browser Skill / MCP | 独立；无新增 ego/CUA 专用 Backend；ego lite 仅作为通用手动候选可被显式添加与通用 CDP 探测 |

关键边界：
- 发现阶段只读 OS 元数据 + 签名读取；不执行候选，不启动浏览器。
- `identity_auto_trusted` / `auto_eligible` 只决定“是否允许自动选择”，不是授权；真正启动仍在工具权限与 Authority 下发生。
- 发现快照、验证事实、Live Session 三者分离；刷新不触碰 Live Session。
- 验证缓存只在进程内内存；不新增数据库/跨重启持久化。
