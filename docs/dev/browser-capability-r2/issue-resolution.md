# R2 问题定位、修复与复验

| # | 现象/预期不符 | 复现与锁定 | 根因 | 修复 | 复验 |
| --- | --- | --- | --- | --- | --- |
| 1 | 同名未知 Bundle 被当 Chrome 且可自动选择 | `r2_discovery` 同名测试红：product=Some(Chrome) auto=true | 预设匹配在未知 bundle 存在时仍回退路径/exec 名称；无签名信任 | 有 bundle_id 且未知时不回退；`evaluate_identity` 校验 bundle/签名/预设 Team ID | `r2_discovery` 8/8 绿 |
| 2 | 未枚举 Chromium 浏览器永远 Unsupported | `r2_discovery` generic 测试红：status=Unsupported launcher=None | 旧分类只接受 product Some | 开放候选 product=None + 协议提示 Cdp + 通用 CDP 验证；Brave 预置开放通用候选 | 8/8 绿 + 真实 Brave 发现/验证 PASS |
| 3 | 手动添加的 ego lite 被 alias 到 Unsupported 自动候选 | CLI `browser test custom-ego` 返回 unsupported 预置原因 | add_manual_candidate 对所有同 exe 条目去重，包括不可用条目 | 仅对可用 Candidate 去重；Unsupported/Invalid 允许手动覆盖 | CLI 真实验证 PARTIAL CDP（click/scroll 超时未验证）；Desktop Brave 手动成功 |
| 4 | 测试连接取消后候选视图仍显示 Unverified | Desktop 取消测试后 row 回到待首次验证；bridge 调试 settings 复查 | 取消命中锁等待分支直接 return 未记入 VerificationStore；renderer 刷新竞态 | 所有取消/提前返回分支记录当前 attempt 失败；attempt 令牌防迟到覆盖；UI 即时显示“测试已取消”并忽略迟到事件 | Desktop 取消脚本 PASS，子进程 0 残留，后端状态为 failed[cancelled] |
| 5 | ego lite 探测因 scroll 15s 超时拖慢 15s 且误标 Unsupported | CLI 测试 15s，scroll detail timeout | 探测无单项上限；单次超时被当永久 Unsupported | 可选探测 5s 超时；Timeout/Disconnect 记 Unverified（不永久禁止）；scroll 放最后减少阻塞；Session 门控只拦截明确 Unsupported | 复验：热运行 2.04s 15/15 Supported；冷运行 10.86s click/scroll Unverified 并按 Partial 输出 |
| 6 | Desktop 取消慢浏览器后刷新竞态导致旧状态闪烁 | 首次 R2 Desktop 脚本 waitForFunction 超时，debugRows 显示 unverified | 本地取消状态被 refresh 覆盖前未渲染失败文案 | UI 立即显示取消；事件按 testId 匹配；attempt 保护后端；测试等待取消文案后复验 | Desktop 脚本 PASS |
| 7 | 自动发现与手动添加重复/同 exe 冲突 | manual 测试/桌面添加 | 需明确重复处理 | 可用自动候选重复→拒绝并给候选 ID；手动配置重复→拒绝；不可用自动候选允许手动覆盖 | `browser_r2_manual` PASS；A12 行为确认 |
| 8 | 配置保存后仍需重启 Runtime（旧 R1 行为） | R1 Desktop 脚本断言“需重启” | Browser 句柄只在构造时消费配置 | LoadedConfig 携带完整配置；reload/turn 调用 `set_configuration` 热应用；移除 restart_required | R2/R1 Desktop 脚本均 PASS，保存后即时生效 |
| 9 | 真实 Brave 首次使用可能重复探测启动 | 真实 Brave 验收 | 若验证独立启动会双进程 | `ensure_live` 在 Live Backend 上探测并缓存；`via_live_session=true`；真实验收断言 | `r2_real_browser` 真实 Brave PASS，`R2_REAL_FIRST_USE_CACHE_HIT` |
| 10 | Windows/Linux 未枚举 Chinarium 元数据无提示 | 设计评审 | 原 framework_hint 仅 macOS | 引擎布局文件检测 `icudtl.dat`+pak/snapshot；Linux 系统所有权评估；Windows 保守处理（Authenticode 未实现并披露） | `chromium_engine_layout...` 测试绿；Linux/Windows 实机 DEFERRED |
| 11 | 仅部分能力未确认（Unverified）仍被标为整体 Verified，CLI 文本未列 unverified | `verify::tests::unverified_capability_marks_capabilities_partial` 红：`is_partial()` 为 false | `is_partial` 只检查 Unsupported，未包含 Unverified | 任一非 Supported 能力即 Partial；CLI 文本显式输出 unverified 列表 | 单元 84/84 绿；最终 Release 冷运行 ego 输出 Partial（click/scroll unverified） |
| 12 | Discovery 扫描从 R1-B 16ms 退化到约 468ms（每次设置/热刷新） | 确定性计时 `DiscoveryInput::system` 466ms；逐 app 实测 cmux/iTerm/Downie 签名校验占约 357ms | macOS `app_from_path` 对全部 URL Handler（含已知非浏览器）先做 Security.framework 签名有效性校验，之后才过滤 | 已知非浏览器 Bundle ID 在读取 plist 后、签名校验前跳过；浏览器候选与身份事实不变 | 实测 system 77–109ms（候选仍 5 个）；`discovery_macos` 真实发现 PASS；Desktop/Provider 复验通过 |

## TDD 证据

- `evidence/red-green.txt` 记录首批红测试失败输出与转绿命令/结果。
- 后续行为以新增测试先行/锁定（如取消状态、attempt 迟到覆盖、能力门控、热配置、手动配置）并保持回归。
