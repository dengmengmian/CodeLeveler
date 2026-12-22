# R2 自动协议识别、按需验证与能力协商

## 协议提示（不是兼容声明）

- 已知预设数据表给出协议提示（Chrome/Edge/Chromium/Brave→CDP，Safari→WebDriver；Firefox/ego lite 预置保持 Unsupported/Unknown）。
- 未枚举应用仅在可靠元数据表明 Chromium 家族时提示 CDP：
  - macOS：`Contents/Frameworks` 中存在含 `chrom` 名称的 framework，或 framework 版本目录为四段数字版本且含 `Libraries/libEGL.dylib`，或 Resources 同时有 `icudtl.dat` + `v8_context_snapshot.bin`。
  - Linux/Windows：可执行文件同目录/资源目录存在 `icudtl.dat` 且存在 `resources.pak` / `v8_context_snapshot.bin` / `snapshot_blob.bin`。
- 显示名、`--version` 成功、产品名关键词均不作为协议兼容证据；未知协议保持 Unsupported；不自由文本猜测协议。

## 按需验证时机

- 默认启动/打开设置/重新扫描/每次模型请求不启动任何浏览器。
- 触发路径：首次真实使用（`navigate`→`ensure_live`）、用户点击“测试连接”/`leveler browser test`、身份变化导致缓存失效后的再次使用。
- **首次真实使用不重复启动**：验证在即将使用的 Live Backend 上执行 `probe_backend`，确认后同一 Session 继续导航；`VerificationFact.via_live_session=true`；真实 Brave 测试打印 `R2_REAL_FIRST_USE_CACHE_HIT via_live_session=true`。
- **测试连接**：在 `profile/verification/<pid>-<counter>-<nonce>` 创建 0700 临时目录，启动隔离 Profile，握手/探测后 shutdown 并删除临时目录；不触碰 Live Session/其他 Session tabs/用户真实 Profile。

## 探测契约（CDP）

核心（失败即 `ProtocolNotEstablished`/`ProtocolIncompatible`，不记录成功）：
1. 启动成功、DevTools endpoint 发布、WebSocket 连接、`Target.setAutoAttach`；
2. `new_tab` → 导航内置 data URL 表单页 → `snapshot`（验证 Runtime/Page/DOM 基础自动化）。

可选能力（各自有 5s 探测上限；按结果标记 Supported / Unsupported / Unverified）：
`fill`,`type`,`press`,`select`,`click`（点击后标题需变为 `probe-ok`）、`screenshot`、`console`、`page_errors`、`network`、`scroll`（放最后，避免慢命令阻塞其他探测）。
- 协议明确 `Unsupported` 才记录 Capability Unsupported；单次 Timeout/Disconnected 记为 Unverified，不因单次超时永久禁止（后续显式操作仍可尝试；真实操作返回 Unsupported 时本 Session 记忆）。
- CDP 域协商：`attach` 分别 enable Page/Runtime/DOM/Log/Network；Page/Runtime 均失败则协议不兼容；可选域缺失时对应操作返回准确的 `Unsupported`（`navigate/snapshot/eval/act/screenshot/inspect` 门控）。
- WebDriver（Safari）：启动并创建 WebDriver Session 即握手完成；能力契约标记 console/page_errors/network/headless Unsupported（Partial）；无 WebDriver 观测通道不伪装为空结果。

## 失败分类（类型化）

`VerificationFailureKind`：`not_found`, `identity_changed`, `not_executable`, `identity_unverified`, `authorization_required`, `launch_args_incompatible`, `process_exited`, `launch_timeout`, `protocol_not_established`, `protocol_incompatible`, `partial_capabilities`, `session_disconnected`, `cancelled`, `environment_error`。
- 真实证据：CFT/Chrome → `verified (cdp)`；Brave → `verified (cdp)`；ego lite 手动 → 冷运行 `partial (cdp, click/scroll unverified)`、热运行 `verified (cdp, 15/15 supported)`；损坏脚本 → `failed [process_exited]` exit code 7；取消 → `failed [cancelled]` 且子进程/临时目录清理；Safari 预置 → opt-in，未实机（Remote Automation 未开启时类型化 `Prerequisite`）。
- 启动失败不静默切换到其他产品；真实默认缺失/启动失败由上层返回结构化错误，模型可自主显式选择合法候选。

## 选择规则

1. 已有 Tab/Ref：只在其所属 Live Session 上操作，旧 Ref 发送给新浏览器返回 `TabClosed`/`RefStale`。
2. 本次显式指定（产品名或候选 ID）：`resolve_target` 优先，不能被已有 Live/系统默认覆盖；切换被另一 Session 占用时返回结构化 `Conflict`，不销毁其他 Session。
3. 已有有效 Live Session：未要求切换时复用；配置热变更不杀死 Live。
4. 配置默认：产品/自定义 ID/候选 ID；失败准确报告原因与候选。
5. 自动选择：合格 OS 默认（非 Safari）→ Chrome/Edge/Chromium 产品优先 → 其他 auto-eligible 通用 CDP 候选按来源/渠道/ID 确定性排序。
6. 执行失败不自动换浏览器，不自动连接用户登录态/ego Skill/MCP/Computer Use。
