# R3-B0 总报告

阶段状态：`IMPLEMENTATION COMPLETE`、`VALIDATION COMPLETE`、`COMMITTED`、`INTEGRATED`；`NOT_RELEASED`、`NOT_INSTALLED`（本轮不发布、不替换本机安装版）。最终提交/集成/清理见 [final-gates.md](final-gates.md) 与 [integration.md](integration.md)。

## 30 个问题回答

1. **七项缺陷是否全部关闭？** 是：B0-01..B0-07 全部根因定位、修复、自动化与真实验收（台账见 issue-resolution.md）。
2. **根因分别是什么？** B0-01 Chat 激活仅内存无持久权威；B0-02 `Browser.close` 后 200ms 强杀抢 Cookie flush；B0-03 browser-level autoAttach 使 popup target 等 debugger resume（并发现后台输入 5s 节流）；B0-04 adopt_new_tabs 无 opener 证据按点击者收养；B0-05 snapshot 先 bump 后调用/JS 先清 DOM/无串行/重启复用代际；B0-06 Server `resolve(None)` 与 App 双规则；B0-07 无锁先删 DevToolsActivePort 且裸 LaunchExited。
3. **是否有同根通用 Runtime 问题？** B0-01 是通用 Capability Activation 恢复缺陷（所有非默认 Tool Pack 同受影响），已在通用 Session/activation cell 修复，不只 Browser；其他为 Browser/Capability/Server 各自责任层问题。
4. **同 Session Resume 是否恢复 Browser 激活？** 是：3/3 新进程 `--resume` 首请求 active=[Browser]。
5. **恢复后首 Provider 请求是否真实包含 Browser 工具？** 是：3/3 首请求 13 tools，含 browser_tab/browser_act/browser_inspect，schema 3900（增量 904 tokens）。
6. **是否需要重新 enable？** 否：3/3 恢复样本首个请求已包含 `active_capabilities=[Browser]` 与全部三 Browser 工具；2/3 模型未调用 `capability enable`，g2 模型在首步访问旧 Tab 懒启动报错后自行调用了一次 enable（模型自选行为，不是恢复前置条件，也不影响首请求已暴露工具）。
7. **是否保留已禁用能力状态？** 是：无 disable 协议时不恢复未知/退役 id；当前权限/可用性每轮重算，未授权/不可用不暴露；恢复不当作永久授权。
8. **是否出现新的 False Completion？** 否：P01–P10 False Completion = 0；失败/冲突/取消样本均如实报告或以服务端事实验证。
9. **Cookie 连续 20 轮结果？** 20/20 持久 Cookie 保留，20/20 LocalStorage，20/20 IndexedDB；每轮独立随机合成标记、无污染、0 残留。
10. **浏览器正常退出耗时增加多少？** 新 20 轮登录关闭平均 56.4ms（最大 71ms；范围 46–71ms），加载页面后的性能探针 3 样本中位 157.1ms（131.7–160.9ms）；对比旧强制关闭 ~205ms 但丢持久 Cookie；是等待真实 flush 的有限成本，非固定 sleep。
11. **是否仍存在强杀导致数据丢失风险？** 是：SIGKILL/崩溃/强制终止不保证 Cookie flush，已明确披露；正常关闭路径不因此放弃回收/进程清理。
12. **window.open 冻结是否解决？** 是：20/20 轮成功，最大 33ms（旧 15s 超时），原页继续操作即时。
13. **autoAttach 及 Console/Network 是否保持有效？** 已定位根因并移除无用 browser-level autoAttach；显式 attach 保持 Console/PageErrors/Network 观测，popup 真实验证通过。
14. **Popup 能否准确归属？** 是：仅 opener 结构化证据；延迟/子 popup 归正确 Session，无证据 unowned，跨 Session 拒绝。
15. **Snapshot 失败后旧 Ref 是否有效？** 是（页面未导航/DOM 未被外部改动）：失败/超时/取消不推进 generation，prepare 不触碰 DOM，仅校验实例/Tab/generation/元素连接后 commit 写标记，旧 ref 可继续使用。
16. **真实导航后旧 Ref 是否正确失效？** 是：导航 bump generation，旧 ref 机械 `RefStale`；重启新 epoch 也不复活旧 ref。
17. **Server 能力接口与真实工具暴露是否一致？** 是：共享 `Browser::capability_fact`；开放候选/默认失败/显式候选/ live/协议能力字段与真实模型工具调用、页面结果一致。
18. **同 Profile 第二实例是否影响第一实例？** 否：flock 先于文件操作、端口文件不删不读旧；结构化 ProfileBusy；A 继续正常，关闭后可重启。
19. **是否存在残留 Browser 进程？** 否：所有测试/样本后带测试 Profile 的 Chrome 进程 0 残留；无关进程保持。
20. **R1/R2 能力是否退化？** 否：R1/R2 真实/确定性测试通过（见 regression.md），三工具/schema/权限/候选校验/观测保持。
21. **工具数量及 Schema Token 是否变化？** 无新增工具/必填参数；CLI 三工具 loaded 904 tokens 不变；默认 10→13 工具仅 Browser enable。
22. **真实模型任务表现如何？** P01–P10 全部达到预期业务/失败/冲突结果；详见 real-provider.md。
23. **是否存在可避免的重复执行和 Token 增加？** 未见框架自动重放/重复读取；P02 resume 个别首步 snapshot/act 因懒启动报错后自行 navigate，g2 模型另自行调用一次 capability enable（模型行为，非自动重试/前置 enable），无 False Completion；取消样本未自动重放服务端 mutation。
24. **最终产品 commit/tree/二进制 SHA-256？** 产品源码提交至 `d4dae8e68e5e96fd2d0000a5773a17e68d41d8d9`（tree `d51c66682e97a0592976fb629a61716c528ef139`）；最终文档/证据提交 `e1b05830bc53ab222da14be3754786b699231d45`（tree `4ffeafef36020613ece74a594a254519fb37c04f`），其后 docs-only 清理验证提交为最终 main HEAD；清洁 release 候选 `leveler` 为 `1.0.30 (d4dae8e68e5e)`，SHA-256 `cb706bbf07816fbefe9ed21f6b096a3ecb4fee17582ef3d673c5bb7ebe2d3626`（size 93632224）。
25. **是否安全合入最新本地 main？** 是：本地 fast-forward main `96e340fe` → `d4dae8e6` → `e1b05830`（后续仅 docs-only 清理验证提交），未 push/tag/release；R2 与 R3-A 祖先保持。
26. **其他并行专项是否完整保留？** 是：mindspace worktree 与 main 其他提交未触碰；整合前核对 main 无新增。
27. **临时 worktree/分支/测试资源是否清理？** 是：worktree 移除、完全合并分支 `browser/r3b0-reliability-continuity` 删除、`/tmp/r3b0-exp`、`/tmp/r3b0-evidence`、`/tmp/r3b0-red` 删除；本轮测试进程 0；main clean；mindspace 未触碰（`evidence/cleanup.txt`）。
28. **当前正式安装版是否保持不变？** 是：`/opt/homebrew/bin/leveler` 1.0.30 (712a3e40b852) SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12` 未替换。
29. **是否具备启动 R3-B 多实例架构开发的条件？** 是：七项基础已稳定，真实测试/Provider/门禁提供基线；R3-B 多实例/租约等未提前实现。
30. **保留到后续阶段的问题？** R3-B：BrowserSession/Instance 租约、父子独立 scope、默认临时 Profile、多实例隔离；R3-C：Profile/Mode/Headed/UI/CLI/环境选择、路径权限/legacy 策略；R3-D：完整未知副作用语义、孤儿/崩溃恢复守卫、Desktop 空闲/关闭策略、Server 单租户/多租户边界；R4/后续：Safari 真机、Windows/Linux 实机、独立 Brave/Edge 真机、跨产品 Profile 兼容、外部 CUA/ego/MCP 边界。

## 剩余风险与未验证

- 完整网页副作用未知结果语义仍为 R3-D 范围：本轮取消/断线样本保留现状（取消工具只报告 cancelled，服务端副作用可能已发生；P09 记录 mutation 已发生且不自动重放；工具未知结果结构化标记未扩）。
- 崩溃孤儿童（Host SIGKILL）与 Profile Registry/租约/临时 Profile 属 R3-B/D；本轮仅阻止第二 Leveler 实例破坏第一实例，不清理外部孤儿 Chrome。
- Safari 真机、Windows/Linux、独立第三方浏览器、真实外网登录/MFA 未验证；本机第三浏览器回归用开放候选 CFT wrapper。
- R3-B0 不改变多 Session 共享单 Browser/单 Profile、父子共享 scope 等 R3-A 已审计架构限制。
- 真实 Provider 每项单样本（P02 三组、Cookie 20 轮），不作统计显著性结论。
