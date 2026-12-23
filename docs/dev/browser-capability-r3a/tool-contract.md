# 工具契约与模型自主能力（专项 N）

> 结论先行：维持现有 **3 个原生工具**（`browser_tab`、`browser_act`、`browser_inspect`）与约 904 loaded schema tokens 的量级；Profile 管理**不做成模型工具**（属产品设置/Host 授权）。现有三个工具不能表达“使用哪个已授权 Profile/运行模式”，因此 R3-C 最小必要扩展是在 `browser_tab` 增加可选的 **Host 暴露环境选择参数**（不透明 token，仅允许当前会话已授权列表），而不是新增第四工具/Profile 管理工具；模型仍自主决定是否使用、选择哪个已暴露环境、操作页面与完成判断；不按关键词/域名/自然语言自动切 Profile。

## 1. 当前工具面（源码与 schema 事实）

| 工具 | 输入（`deny_unknown_fields`） | 职责 | 约束 |
| --- | --- | --- | --- |
| `browser_tab` | `action ∈ {navigate,snapshot,screenshot,reload,list_tabs,new_tab,select_tab,close_tab}`；可选 `url`、`tab`、`browser`（产品/候选 ID） | 页面/标签导航与读取 | `browser` 参数拒绝 `/`,`\`,`..` 路径形；仅 `browser_tab` 有 `browser` 参数；描述声明共享项目 Profile 与切换行为（R1 修正文案）；RiskLevel::Network |
| `browser_act` | `action ∈ {click,fill,type,press,select,scroll}`；`ref`、`text`、`key`、`values`、`dx`、`dy`、`tab` | 用户式交互 | ref 必须来自最新 snapshot；RiskLevel::Network；不支持并行声明（默认） |
| `browser_inspect` | `what ∈ {console,page_errors,network}`；`tab` | 观测通道 | RiskLevel::Network（R1 修复）；`supports_parallel=true`；Safari 无通道明确 Unsupported |
- 三工具 `requires_workspace=false`；`execute` 前置检查 `NetworkScope::Internet|Any`；`with_call_authority(full_execution())`；`cancellable!` 仅 drop future；`BrowserOutput` 结果由 dispatch 加 `[EXTERNAL DATA — source_class=browser authority_class=untrusted_data]`。
- Schema token：R2 实测 loaded_schema_tokens=904（本轮 P01/E06/P05b stderr 复核 904；browser 活跃后总 tool_count 13、schema_tokens 3900）。
- 描述只陈述能力，不含流程建议（测试 `browser_surface.rs::the_descriptions_state_capability_not_procedure` 锁定）。

## 2. 对 R3 的评估（10 问）

1. **三个工具是否足够支持 R3？** 对页面/标签操作仍足够；缺口仅在“选择 Host 授权的 Profile/模式环境”。不需要第四个工具。
2. **能否通过现有 Browser Session 上下文传递 Profile？** Host 可以把当前会话绑定的默认环境注入会话上下文/工具结果（显示标签+模式），工具调用省略环境参数即使用默认绑定。这覆盖单环境任务（大多数普通用户零配置）；但不能覆盖同 Session 内需在多个授权环境间自主选择（如请求同时看 Personal 与 Business）的用例。
3. **是否需要新增参数？** 需要**一个可选、受 Host 校验的 `environment`（或 `profile`）token 参数**，放在 `browser_tab`（选择/打开环境的动作：navigate、new_tab 以及可选所有调用）；不能是文件路径/名称自由文本；仅接受 Host 在本次会话合法暴露的 opaque token/已授权环境列表项。
   - 为何现有参数不够：`browser` 只选浏览器产品/候选（executable），不含 Profile/数据目录/模式；ToolContext 没有 Profile 字段；要让模型自主选择多个已授权 Profile 必须显式输入。
   - 为何不建议新增 Profile 管理工具：创建/删除/登录/删除数据是用户权限动作，模型无权；新增工具会产生第二套权限/授权面并增加 schema 与误用；`capability` 工具已足够暴露 browser 包。
4. **是否需要新增独立 Profile 管理工具？** 否。管理在 Desktop Settings/CLI 高级入口；模型仅可使用已授权环境。
5. **哪些操作只由产品设置入口完成？** 创建/删除 Profile、删除数据、绑定浏览器/渠道、设置默认模式、授权哪些 Profile 可见/可被哪些会话使用、手动登录窗口打开/关闭（用户操作）、安装/移除浏览器（R2 已有）。
6. **模型是否需要看到所有 Profile？** 不。只看到当前会话/任务被 Host 授权暴露的环境（通常默认环境 + 用户显式授权/会话选择的少量环境）；不暴露其他账户/项目 Profile 列表。
7. **如何避免暴露与当前任务无关账号信息？** 不注入所有 Profile 名称/登录状态；Host 仅给授权环境的最小标识（显示名/Host token/模式/类型）；不包含站点、cookie、账号、路径；默认单环境不注入列表；多环境仅在用户/会话授权时暴露必要项。
8. **如何避免每轮重复注入大量 Profile 列表？** Host 把授权环境作为会话/上下文稳定段（与工作区/权限类似，由既有上下文缓存复用）而非每轮动态追加；列表变化才更新；模型通过工具结果/目录获知（类似 `browser` 候选错误列表），并有小上限；不把完整 Profile 内容/技术细节放入 prompt。
9. **如何避免模型擅自选择其他已登录账号环境？** 非授权环境不在模型可见候选，工具参数只接受 Host 校验 token；未授权/未知 token 返回结构化拒绝（不提示其他环境存在）；Host 以用户/会话授权为唯一来源；不按自然语言关键词/域名匹配自动选 Profile；切换环境是一次显式工具输入，由模型根据用户明确指令选择。
10. **如何避免 Profile 管理成为第二套权限系统？** Profile 授权是 Host 资源授权（与用户本地设置/会话选择同位），不变成新的 Runtime 权限模式/审批引擎；工具仍走既有 ToolHost Network/API 权限；删除/创建不在模型工具面；Full/Auto/Restricted 现有契约不变。

## 3. 目标工具契约（R3-C 最小扩展）

```text
browser_tab:
  action, url?, tab?, browser?,
  environment?: string   // Host-issued opaque id from the session's authorized
                         // environment set; never a path, cookie path, user
                         // data dir, debug URL, PID, or shell arg
browser_act / browser_inspect:
  保持现状；可选 environment 仅用于校验/定位已打开环境？默认使用会话活动环境；
  建议首版允许 browser_tab 选择/切换环境，其他工具沿用该会话当前环境，避免每个调用重复携带
browser_tab result:
  增加 environment: <display label> · <kind> · <mode>（来自 Host 元数据，不含路径/token）
  browser: <candidate identity> ...（现有）
```

- 若所选环境当前被占用：结构化 `ProfileBusy` 错误（不含路径/他人敏感信息）；不自动换默认环境/不自动复制/不排队。
- 若模式需要重启（Headless↔Headed）：返回明确“需要关闭并重新打开环境；页面/Tabs 不保留；Profile 数据保留”；模型/用户显式决定；不能自动关其他 Session。
- 环境 token 格式/校验：Host 生成不透明短 token（或受控 id 格式），只来自会话授权表；工具 parser 拒绝 `/`,`\`,`..`,控制符,长度超限；Browser/Host 拒绝未授权 token。
- 环境省略：使用会话默认绑定（零配置时为系统自动临时环境；不暴露 `/tmp` 路径，显示“临时环境”）；普通用户无感。
- `browser` 候选参数保持 R2 语义（默认/显式产品或 Host 候选 id），与 `environment` 正交：环境绑定浏览器族时显式 `browser` 与之冲突应返回结构化错误，不静默换产品/目录。
- 描述更新（非流程建议）：说明 `environment` 只接受宿主在本会话提供的环境标识；说明 `browser_act` 动作派发可能已发生、结果需通过 snapshot/inspect 观察；说明切换模式会重启且不保留页面；保持描述陈述事实。

## 4. 模型自主与禁止项

- 允许模型自主：是否使用浏览器、页面动作/观察顺序、是否重试只读观察、是否上报需要用户登录、在已授权环境列表内选择环境。
- 禁止：按用户自然语言关键词/网站域名自动切 Profile；根据模型自由文本决定 Session 恢复；根据错误字符串控制重试策略；强制所有模型固定操作顺序；新增 Browser Agent Loop；模型传任意 Profile 路径/真实浏览器数据目录/Cookie 路径/调试 endpoint/PID/shell flags；静默改用其他环境/账号。
- 环境授权由 Host/用户提供；模型只选择合法暴露候选；没有合法候选时返回结构化 unavailable（默认临时环境通常可用）。

## 5. 错误与结果语义（工具层）

- 取消/超时/断线动作结果按 `side-effect-integrity.md` 标记 `not_sent` vs `outcome_unknown`；不改变工具名/动作枚举。
- 结构化错误种类/消息保持机械事实、不指导流程（现有测试锁定）；新增 `ProfileBusy`/`EnvironmentUnavailable`/`EnvironmentRestartRequired`（或复用 `Conflict`/`Unsupported` 带类型化 detail），不泄露内部路径。
- 外部内容标记继续由 dispatch 统一加；工具结果中的环境/浏览器身份是宿主生成，不是外部页面内容（标记仍覆盖整个 browser 工具结果，保持现状最简单）。
- Safari Unsupported 通道/headless 事实保持；环境绑定 Safari 的 persistent Profile 不支持应返回 Unsupported，不伪装。

## 6. Schema 成本与回归验收

- 测量：R3-C 实现时记录 loaded schema tokens（当前 904；新增可选参数与描述预算目标 ≤ +100 tokens，整体 ≤ ~1000；若超预算需重新审视文案/字段）。R2 baseline 已记录 904；不得每轮注入 Profile 列表 token。
- 测试（R3-C TDD）：
  - 仍恰好 3 个 browser 工具且动作归属不重叠（更新 `browser_surface.rs` 断言环境参数存在且拒绝路径形）。
  - 模型输入任意路径/未授权 environment token → 拒绝，未启动进程/未读目录；Host 授权环境列表过滤正确。
  - 省略 environment 走默认/临时环境零配置；单环境不注入列表；多授权环境名称不泄露到无关会话。
  - 跨 Profile 切换不自动杀其他 Session；Busy 结构化；模式重启需显式动作。
  - Full/Auto/Restricted 仍走同一 NetworkScope/审批；无新工具权限绕过；Full 下仍不能通过 tool schema 传路径。
  - 真实 Provider 样本（P01/P03/P04 回归 + 新增多环境授权样本）False Completion 0、EXTERNAL DATA 标记完整。