# B0-06 — Server Browser Capability 状态准确性

## 根因

`leveler-server/src/http/mod.rs` `/v1/capabilities` 使用 `Browser::resolve(None)`（只接受内置 `BrowserProduct`）。App turn 组合使用 `has_supported_candidate() || has_live_session()`（支持开放/自定义候选，且任意显式候选可用即暴露工具）。两者产生第二套规则：配置 default=edge 缺失但 Chrome 可用时 Server 报 `available=false` 而实际工具可用；开放候选作为默认时 `resolve(None)` 报 “selected candidate has no built-in product id”；也无法区分 installed / supported / default failed / live。

## 修复（单一事实源）

- `capabilities/leveler-browser/src/types.rs`：新增 `BrowserCapabilityFact` + `BrowserCapabilityCandidate`。
- `Browser::capability_fact()`：从 discovery report 与 live 状态一次性生成：
  - `installed`（发现任意浏览器条目，含 unsupported/invalid）；`supported_candidate`（静态可用可驱动候选）；`candidates`（id/product/name/protocol/auto_eligible，无私有路径）；
  - `default_available` + `default_product`/`default_candidate`/`default_reason`（默认选择链：配置 default → automation default；失败原因供诊断）；
  - `tool_available = supported_candidate || live`（与 App 组合一致）；
  - `live`、`live_connected`（连接回答）、`live_product`/`live_candidate`、`live_capabilities`（协议协商事实）、`reason`（工具不可用原因）。
- `Application::browser_capability_fact()` 使用当前配置 generation 刷新 discovery 后返回该事实；`capability_availability`（每轮工具组合）改用同一 `tool_available`，删除 Server 独立判断。
- Server `capabilities_body/browser_capability_json` 输出：保持旧字段语义兼容：
  - `available` = `tool_available`（旧客户端仍判断是否需要工具）；
  - 默认成功时 `product`（内置）与 `candidate`（稳定候选 id）；默认失败时 `default_reason`；
  - 新增 `installed`、`supported_candidate`、`default_available`、`tool_available`、`candidates`、`live`、`live_connected`、`live_product`/`live_candidate`/`live_capabilities`、`reason`；
  - 所有 reason 走 `ServerState::sanitize_message` 脱敏（不暴露 home/state/workspace/内部敏感路径）。
- 不新增第二份发现/可用性规则；Server 不暴露 Profile 路径/凭据/内部文件。

## 验证

- unit（`leveler-browser`）：无浏览器、Chrome/默认、default=edge 缺失但 Chrome 显式可用、开放候选默认（product=None）、仅 unsupported（Firefox）与无浏览器区分。
- unit（`leveler-server`）：兼容字段与新增字段 JSON 投影，default 失败/开放候选/无候选三种分支。
- Red（`evidence/red-server-capability.txt`）：default=edge 缺失 + Chrome 可用时 Server 返回 `available=false`；开放候选默认时缺 true；`red` 断言失败。
- 真实隔离 Server（`evidence/server-capability-scenarios.json`）：

| 场景 | 真实 Server 结果 | 真实工具/页面 |
| --- | --- | --- |
| 1 无 Browser 配置，正常候选 | `available=true, product=chrome, candidate=chrome-for-testing:6b400d65, default_available=true, live=false→true` | P08 模型 enable browser 后 `navigate /a` + `snapshot`，页面 heading `"Session A"`，/a 1 次请求（`p08.json`） |
| 2 默认 Edge 不存在，Chrome 可用 | `available=true, supported_candidate=true, default_available=false, default_reason` 含 edge；candidates 含 chrome | 模型先试 edge 得到精准错误，再显式 `browser=chrome` navigate，页面 `"Session A"`（/a 1 次） |
| 3 默认产品不可用，开放候选可用 | `available=true, default_available=false, default_reason(edge), candidates 含 open-browser`；模型用 `browser=open-browser` 成功 | live_candidate=`open-browser`，page `"Session A"` |
| 4 只有开放候选（配置默认） | `available=true, product 缺省, candidate=dynamic-browser, default_available=true, tool_available=true` | 模型默认 navigate 通过 open candidate 加载 `"Session A"`（identity Dynamic Open Browser (dynamic-browser, cdp)） |
| 5 只有不支持的浏览器 | 本机无法隐藏系统 Chrome/CFT；确定性 DiscoveryInput（Firefox-only）验证 `installed=true, supported_candidate=false, tool_available=false, candidates=[]` + JSON 投影 | 无真实机器可复现环境 → 标注确定性等价验证 |
| 6 没有浏览器 | DiscoveryInput 空验证 `installed=false, available=false, reason` | 同上（真实机器限制记录） |
| 7 Browser 尚未激活 | 初始 Server `live=false, live_connected=false, available=true`；模型首请求 11 tools（无 browser_*），随后 `capability enable browser` | `tool_surface_changed` initial active=[] → model_requested active=[Browser] tool_count 14（P08/p01） |
| 8 Browser 已激活 | enable + 真实 navigate 后 `live=true, live_connected=true, live_capabilities.protocol=cdp`，能力表 navigate/snapshot/click/console/network 等 supported | 模型成功 `browser_tab navigate/snapshot`，页面 `"Session A"` |
| 9 浏览器卸载/候选失效 | 移除 dynamic-browser 可执行文件后：`default_available` 变 false + `default_reason` 指出候选不可用，candidates 移除该 id；**live 仍存在且 connected=true**（既有会话连接仍可用），系统 Chrome 仍使 `supported_candidate/available=true` 如实区分 | 现有 live 保持；重启/新默认选择将由 default_reason 准确拒绝 |
| 10 重新扫描后新候选生效 | 恢复可执行文件后下一次 `/v1/capabilities` 重新 discovery：`default_available=true, candidate=dynamic-browser` 恢复 | 同 Server 无需重启进程 |

- 本机无真正“只有不支持浏览器/无浏览器”环境（系统 CFT 始终被 LaunchServices 发现）；这两分支由共享 `Browser::capability_fact` 确定性测试 + Server JSON 投影测试覆盖，并如实标记未做该环境真机 Server 运行。
