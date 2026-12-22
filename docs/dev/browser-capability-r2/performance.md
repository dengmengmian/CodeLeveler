# R2 性能与 Agent 效率

同机 macOS arm64（Darwin 27.2.0）；R1-B 参考来自 `0af443ad` release（`docs/dev/browser-capability-r1b/evidence/performance.json`），R2 候选来自最终干净提交 `1e746d23` release（`1.0.30 (1e746d234be8)`，SHA-256 `ba0d3cfa751aa3a1b887afef6eb0861110e24c8596378ac6a6502520fdef376b`）。原始数值见 `evidence/performance.json` 与 `evidence/provider/*.json`。单样本真实模型结果只证明行为，不用于统计显著结论。

## 确定性指标对比

| 指标 | R1-B（参考） | R2 最终候选 | 变化 / 解释 |
| --- | --- | --- | --- |
| CLI 启动 `leveler -V` | median 9.55ms（n=20） | median 9.65ms（n=20；8.04–10.57） | +0.10ms，无明显回归 |
| 设置/发现冷扫描（DesktopBridge 首次） | 16.61ms | 103.84ms | +87ms：真实 Security.framework 代码签名/Team ID/有效性读取（R2 核心安全要求） |
| 设置/发现热扫描（同进程 n=20） | median 2.30ms（n=20） | median 78.75ms（n=20；76.45–91.44） | 每次仍是一次只读发现（读 plist + 5 个浏览器候选的签名校验）；已移除已知非浏览器 URL Handler 的签名成本（修复前约 468ms），不在每模型请求/每工具调用执行 |
| 发现阶段额外浏览器进程 | 0 | 0（before/during/after/final 均 10，均为既有用户 ego lite 进程，未新增） | 不启动候选/不 spawn 外部工具 |
| Browser 工具数量 | 3 | 3 | 未增加 |
| Browser schema 开销 | loaded 886 tokens | loaded 904 tokens（初始 surface 3590 → 含 Browser 4494；14 tools） | +18 tokens，仅候选选择说明与准确描述 |
| 首次真实导航（含首次启动+协议探测） | 零配置 navigate 484ms | P01 首导航 819ms；P08 首导航 860ms；P04 显式 Brave 首导航 908ms | 多出真实 CDP 握手 + 能力探测（15 项）；同一进程后续操作 0–26ms |
| 后续 Browser 操作 | 2–10ms | P01 2–10ms；P08 0–24ms；P04 3–9ms | 同量级 |
| 独立测试连接验证耗时 | 无此项 | CFT median 936.45ms（922–942）；Brave median 1094.83ms（977–1104） | 独立隔离 temp profile 启动+握手+15 项探测+关闭+清理；测试后 0 违规进程 |
| 缓存命中 / 重复启动 | 无 | 首次使用 `via_live_session=true`（无第二次启动）；P08 同一 Live Session 14 请求/13 工具调用只启动一次；测试连接后首次使用复用缓存 | 真实 Brave acceptance 与 Provider 样本验证 |
| 取消/关闭残留 | 0 | 0（P10 Chrome 13→0；Desktop 取消/窗口关闭/Provider 0） | 未回归 |
| 业务完成率 / False Completion | A–F 通过 | 11 个有效样本任务全部完成预期（P01/P03/P04/P05/P08/P10/P11 表单服务端+DOM；P07 诊断；P09 准确报告失败）；False Completion = 0 | 行为证据 |

## 真实 Provider 指标（最终 release，单样本）

| 样本 | Req / Calls / Errors | Tokens in/cached/out/reason | Wall / BCT / SCT / Closeout |
| --- | --- | --- | --- |
| P01/P02 零配置 CFT 表单 | 8 / 7 / 0 | 62,396 / 57,025 / 261 / 55 | 12.766s / 10.446s / 12.310s / 1.864s |
| P03 第三方 Brave（配置候选 ID） | 9 / 8 / 0 | 71,922 / 64,836 / 338 / 105 | 14.675s / 12.424s / 14.230s / 1.806s |
| P04 默认缺失 + 显式 Brave | 9 / 8 / 1（预期默认缺失） | 72,196 / 65,767 / 610 / 166 | 20.786s / 17.161s / 20.318s / 3.158s |
| P05 默认缺失 + 显式 chrome | 9 / 8 / 1（预期默认缺失） | 71,798 / 65,364 / 510 / 116 | 16.562s / 13.544s / 16.145s / 2.601s |
| P07 页面错误/网络诊断 | 8 / 7 / 0 | 62,266 / 56,599 / 538 / 127 | 16.630s / 10.623s / 16.217s / 5.594s |
| P08 多 Tab | 14 / 13 / 0 | 119,162 / 110,757 / 924 / 260 | 26.455s / 22.507s / 26.019s / 3.513s |
| P09 启动失败 | 6 / 5 / 1（预期 exit 7） | 49,494 / 42,803 / 507 / 290 | 13.778s / 9.271s / 13.537s / 4.266s |
| P10 取消 + 恢复 | 9 / 8 / 0（恢复任务） | 71,728 / 66,675 / 281 / 70 | 17.425s / 15.274s / 17.017s / 1.743s |
| P11 Skill 共存 | 11 / 10 / 0 | 92,446 / 85,282 / 1022 / 549 | 28.782s / 24.048s / 28.356s / 4.308s |

- P01 日志 `tool_surface_changed`：`loaded_schema_tokens=904`，Browser 启用含 `browser_tab/act/inspect` 三工具。
- 默认缺失错误、P09 exit 7 为预期错误，不计为无效重试；无重复调用/无效循环。模型随机性使各样本 tokens/wall 波动，不用单样本宣称性能提升。
- P09 浏览器工具调用 320ms 返回类型化错误；P10 取消后 Chrome 进程树 13→0，后续合法任务成功。

## Discovery 回归定位与修复

- 初次 R2 release 实测发现扫描 cold 480ms / hot 468ms：根因是 macOS `app_from_path` 对所有 URL Handler（含已知非浏览器 cmux/iTerm/Downie/ima/DoubaoWork）先执行 Security.framework 有效性校验；逐项实测这些非浏览器应用占约 357ms。
- 修复：已知非浏览器 Bundle ID 在读取 plist 后、签名校验前过滤（`1e746d23`）；浏览器候选与身份/签名事实不变。复测 cold 103.84ms / hot median 78.75ms；剩余成本为 5 个真实浏览器候选的签名/身份读取，属于 R2 安全要求，且只在发现快照刷新（设置打开/重扫/turn compose）发生，不进入每模型请求或每工具调用。

## 评估原则

- 发现每 turn compose/设置打开/重扫一次，不在每模型请求/每工具调用扫描、不启动候选、不轮询、不新增后台服务。
- 首次使用在同一浏览器进程上探测（一次启动），缓存命中后不重复探测；显式重测按用户请求执行。
- 工具仍 3 个；Schema 仅增加简短候选选择说明；不将全部候选列表/能力矩阵注入每请求。
- 真实模型单样本不用于证明统计性能优势。