# R2 性能与 Agent 效率

同机 macOS arm64（Darwin 27.2.0）；R1-B 参考来自 `0af443ad` release（`docs/dev/browser-capability-r1b/evidence/performance.json`），R2 最终统一候选来自干净产品提交 `e2b6cba1` release（`1.0.30 (e2b6cba175f2)`，SHA-256 `3acfae485ebca6f9665073966201277f8c89a5dbdb866db4786838d521ff428e`）。原始数值见 `evidence/performance.json` 与 `evidence/provider/*.json`。单样本真实模型结果只证明行为，不用于统计显著结论。

## 确定性指标对比

| 指标 | R1-B（参考） | R2 最终候选（统一 main） | 变化 / 解释 |
| --- | --- | --- | --- |
| CLI 启动 `leveler -V` | median 9.55ms（n=20） | median 8.95ms（n=20；7.62–9.74） | 基本持平 |
| 设置/发现冷扫描（DesktopBridge 首次） | 16.61ms | 86.75ms | 增加真实 Security.framework 代码签名/Team ID/有效性读取（R2 核心安全要求） |
| 设置/发现热扫描（同进程 n=20） | median 2.30ms（n=20） | median 76.46ms（n=20；73.26–90.08） | 每次仍是一次只读发现（plist + 5 个浏览器候选签名校验）；已移除已知非浏览器 URL Handler 的签名成本（修复前约 468ms）；不在每模型请求/每工具调用执行 |
| 发现阶段额外浏览器进程 | 0 | 0（before/during/after/final 均 10，均为既有用户 ego lite 进程，未新增） | 不启动候选/不 spawn 外部工具 |
| Browser 工具数量 | 3 | 3 | 未增加 |
| Browser schema 开销 | loaded 886 tokens | loaded 904 tokens（初始 surface 3590 → 含 Browser 4494；14 tools） | +18 tokens，仅候选选择说明与准确描述 |
| 首次真实导航（含首次启动+协议探测） | 零配置 navigate 484ms | P01 首导航 596ms；P03 Brave 首导航 646ms；P04 显式 Brave 首导航 613ms；P08 首导航 526ms | 多出真实 CDP 握手 + 能力探测（15 项）；同进程后续操作 1–23ms |
| 后续 Browser 操作 | 2–10ms | P01 1–14ms；P03 3–14ms；P04 1–4ms；P08 2–23ms | 同量级 |
| 独立测试连接验证耗时 | 无此项 | CFT median 760.78ms（754.95–810.8）；Brave median 852.19ms（825.49–865.94） | 独立隔离 temp profile 启动+握手+15 项探测+关闭+清理；测试后 0 违规进程 |
| 默认缺失错误返回 | 23ms | 105–108ms（含服务调用）；仍快速失败 | 无长时间等待/无重试 |
| 缓存命中 / 重复启动 | 无 | 首次使用 `via_live_session=true`（无第二次启动）；P08 同一 Live Session 14 请求/13 工具调用只启动一次；测试连接后首次使用复用缓存 | 真实 Brave acceptance 与 Provider 样本验证 |
| 取消/关闭残留 | 0 | 0（P10 Chrome 13→0；Desktop 取消/窗口关闭/Provider 0） | 未回归 |
| 业务完成率 / False Completion | A–F 通过 | 表单/诊断/多 Tab/取消恢复/Skill 任务完成；P09 准确报告失败；False Completion = 0 | 行为证据 |

## 真实 Provider 指标（最终 release，单样本）

| 样本 | Req / Calls / Errors | Tokens in/cached/out/reason | Wall / BCT / SCT / Closeout |
| --- | --- | --- | --- |
| P01/P02 零配置 CFT 表单 | 8 / 7 / 0 | 62,289 / 56,690 / 252 / 53 | 15.167s / 12.862s / 14.735s / 1.873s |
| P03 第三方 Brave（配置候选 ID） | 9 / 8 / 0 | 71,533 / 66,677 / 278 / 44 | 15.368s / 13.020s / 14.910s / 1.891s |
| P04 默认缺失 + 显式 Brave | 12 / 11 / 1（预期默认缺失） | 113,048 / 102,616 / 882 / 431 | 27.473s / 24.742s / 27.006s / 2.264s |
| P05 默认缺失 + 显式 chrome | 12 / 11 / 1（预期默认缺失） | 112,113 / 101,509 / 836 / 340 | 24.526s / 21.469s / 24.099s / 2.630s |
| P07 页面错误/网络诊断 | 8 / 7 / 0 | 62,162 / 56,648 / 434 / 59 | 15.159s / 11.294s / 14.771s / 3.477s |
| P08 多 Tab | 14 / 13 / 0 | 117,962 / 108,438 / 776 / 118 | 24.230s / 21.293s / 23.833s / 2.540s |
| P09 启动失败 | 4 / 3 / 1（预期 exit 7） | 29,408 / 24,955 / 319 / 141 | 8.763s / 5.611s / 8.527s / 2.916s |
| P10 取消 + 恢复 | 9 / 8 / 0（恢复任务） | 71,459 / 66,020 / 267 / 63 | 13.574s / 11.535s / 13.152s / 1.618s |
| P11 Skill 共存 | 13 / 12 / 0 | 111,403 / 99,923 / 947 / 422 | 36.537s / 32.840s / 36.137s / 3.296s |

- P01 日志 `tool_surface_changed`：`loaded_schema_tokens=904`，Browser 启用含 `browser_tab/act/inspect` 三工具。
- 默认缺失错误、P09 exit 7 为预期错误，不计为无效重试；无重复调用/无效循环。模型随机性使各样本 tokens/wall 波动，不用单样本宣称性能提升。
- P09 浏览器工具调用 330ms 返回类型化错误；P10 取消后 Chrome 进程树 13→0，后续合法任务成功。
- 统一 main 合并后首轮 P09/P10 的模型未按原生专项约束样本保留于 `evidence/provider/initial-failures/`；上表为修正专项提示后在最终 release 上的有效重跑。

## Discovery 回归定位与修复

- 初次 R2 release 实测发现扫描 cold 480ms / hot 468ms：根因是 macOS `app_from_path` 对所有 URL Handler（含已知非浏览器 cmux/iTerm/Downie/ima/DoubaoWork）先执行 Security.framework 有效性校验；逐项实测这些非浏览器应用占约 357ms。
- 修复：已知非浏览器 Bundle ID 在读取 plist 后、签名校验前过滤（`1e746d23`）；浏览器候选与身份/签名事实不变。最终统一候选复测 cold 86.75ms / hot median 76.46ms；剩余成本为 5 个真实浏览器候选的签名/身份读取，属于 R2 安全要求，且只在发现快照刷新（设置打开/重扫/turn compose）发生，不进入每模型请求或每工具调用。

## 评估原则

- 发现每 turn compose/设置打开/重扫一次，不在每模型请求/每工具调用扫描、不启动候选、不轮询、不新增后台服务。
- 首次使用在同一浏览器进程上探测（一次启动），缓存命中后不重复探测；显式重测按用户请求执行。
- 工具仍 3 个；Schema 仅增加简短候选选择说明；不将全部候选列表/能力矩阵注入每请求。
- 真实模型单样本不用于证明统计性能优势。