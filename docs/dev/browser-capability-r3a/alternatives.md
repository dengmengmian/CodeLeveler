# 推荐架构比较（方案 A–E）

> 结论先行：推荐 **方案 D（分层 Profile/Instance/Session/Tab + 按 Profile 隔离策略）**。它以真实证据兼顾四种 Profile×模式组合、多 Agent 默认隔离、持久 Profile 登录态独占、取消/崩溃局部影响、Server/CLI/Desktop 一致生命周期与跨浏览器适配；改动在现有 crate 内分层落地，不新增 crate/服务/调度器。方案 A 隔离不足且已有实测破坏；方案 B（BrowserContext）隔离有效但非持久且 Safari 无等价；方案 C 隔离强但缺少 Profile 复用与独占模型；方案 E 仅补丁无法满足持久 Profile×多 Agent 的完整目标。

## 1. 方案定义

- **A：保留当前共享 Browser，强化 Tab ownership/Session scope/冲突处理。** 同一进程、同一 Profile 被所有 Active Session 共享；靠 tab owner 与 Conflict 检查防破坏。
- **B：单 Browser 进程 + 每 Agent 独立 BrowserContext。** CDP `Target.createBrowserContext` 为每个任务建独立 cookie/storage 分区；共享浏览器核心进程。
- **C：每个 BrowserSession 独立浏览器进程，按需绑定临时/持久 Profile。** 每个 Agent 会话独占一个进程与 user-data-dir；无跨任务复用。
- **D：Profile/Instance/Session/Tab 四层。** Profile 拥有数据身份；Instance 拥有独占进程与锁；Session 拥有租约与页面身份；Tab/Ref/Generation 属于 Session。临时任务默认 Session 专属 ephemeral Profile+Instance；持久 Profile 独占 Instance 跨 Session 复用数据；按需隔离/复用。
- **E：其他更简方案（现状+最小补丁）。** 保留单例，仅修 cookie 关闭、激活恢复、弹窗归属等局部缺陷，不做 Profile/多实例。

## 2. 统一评估矩阵

| 维度 | A 共享+Tab ownership 强化 | B 单进程+BrowserContext | C 每 BrowserSession 独立进程/Profile | **D 分层 Profile/Instance/Session/Tab（推荐）** | E 现状+局部补丁 |
| --- | --- | --- | --- | --- | --- |
| Reliability | 低–中：一页/一进程错误影响所有；共享状态冲突 | 中：进程崩全挂；Context 释放需协调；临时语义 | 高：隔离故障域；Profile 锁必须补齐 | **高**：实例/会话租约、独立故障域、独占锁、优雅 flush | 中：仍有共享风险 |
| Continuity | 中：跨 Session 污染/误收养；恢复激活丢失 | 中低：Context 不跨重启；弹窗归属复杂 | 高：同 Session 跨 Turn 保留；持久 Profile 跨流程 | **高**：同 Session 跨 Turn 保留、持久 Profile 复用、恢复重建事实清晰 | 中 |
| Autonomy | 低：模型常遇 Ref 冲突/误收页 | 中低：需要理解不可见 Context/跨页边界？ | 高：模型只感知环境候选 | **高**：模型自主选择已授权环境/页面；Host 事实清晰 | 中 |
| Efficiency | 最高（单进程复用） | 高（Context 2.3ms，但多页仍需进程） | 启动每 Session +~0.3–0.4s；只活跃任务占用 | **高**：仅活跃 Session 付启动成本；ephemeral 按需；持久复用数据/验证 | 最高 |
| 隔离强度 | 低：cookies/storage 共享；Full 跨 Tab | 中高：同进程隔离存储，但非 OS/进程；默认 context 扩展存在；Safari 无 | 最高：进程+目录隔离 | **高**：默认独立进程/目录；持久 Profile 独占；显式授权才共享 | 低 |
| 登录态长期复用 | 低–中：共享 cookies，flush 竞态；跨产品风险 | 低：Context 非持久（E04 重启全失） | 中：Profile 需锁/复用策略；同 Profile 并发需拒绝 | **高**：持久 Profile 浏览器拥有数据，独占实例、优雅 flush、Headless/Headed 复用（E01/E02） | 低–中 |
| 多 Agent 并发 | 低：共享状态竞争/误收养 | 中：可并行但同进程 | 高：可并行 | **高**：独立实例并行；同 Profile 明确 Busy；父子隔离（修 P05b） | 低 |
| 浏览器兼容性（CDP） | 全部 CDP 可用 | Context 需 Chrome CDP 能力；非持久；部分 Chrome 版本行为差异 | 全部 CDP/Chromium/开放候选 | **高**：沿用 R2 候选与 CDP；不依赖 Context | 高 |
| 浏览器兼容性（WebDriver/Safari） | 现有 WebDriver 单 session | **无 Context 等价（不可用）** | 单 Safari 实例仍只能 1 automation session（限制） | **明确降级**：Safari Headed-only/单实例/unsupported 如实返回；不伪造多 Session | 现有 |
| 取消行为 | 低：drop 只停等待；共享进程误伤可能 | 中：结束 Context 影响页/进程 | 高：结束租约只关本实例；需优雅释放 | **高**：Session/Instance 租约隔离；取消仅调用；结果未知语义显式 | 低 |
| 崩溃恢复 | 低：全部 tabs/refs 丢，重建冲突 | 低：全部丢；Context 不可恢复 | 高：仅单 Session 丢；Profile 数据保留 | **高**：Instance Lost/epoch，局部影响；孤儿/锁恢复流程；无自动重放 | 低 |
| Server Mode | 低：多 Session 共享 Profile | 中：单进程共享 Profile，多用户 cookies 仍同 Profile | 高：每 Session 临时 Profile/实例；多租户仍需 host 隔离 | **高（单租户默认隔离）**：默认临时 Profile；多租户明确 per-tenant home；无远程管理扩权 | 低 |
| Desktop 用户体验 | 差：切换/冲突难解释，登录不透明 | 需向用户解释“临时环境”不可见，持久力弱 | 良好但需解释多 Profile | **最佳**：默认零配置无负担；高级 Profile 命名/手动登录/关闭/占用/删除清晰 | 差（问题仍在） |
| 无配置默认体验 | 保留现状（但泄漏/污染） | 可自动 Context 但破坏 legacy 登录；需解释持久差异 | 可自动 ephemeral | **保留零配置可用性**；默认临时隔离 + legacy 数据提示/显式启用（见兼容） | 保留现状 |
| 内存（实际测量口径见 performance） | 11 procs / footprint sum ~779MB | 15 procs（2 contexts）/ ~922MB（与 4 extra tabs 15/~870 近似） | 2 实例 22 procs / ~1.42GB | **按需**：仅活跃 Session；同 C 成本，无额外 Context 开销 | 同 A |
| 启动耗时 | ~326ms 首次（一次） | 启动 ~326ms + context 2.3ms | 单实例 ~326ms；第二实例 ~346ms | **按需 ~0.3–0.4s/活跃 Session**；持久 Profile 复用连接/进程（同 Session 多 Turn） | ~326ms |
| Token 成本 | 最低（3 tools 904 schema） | 可保持低，但需避免教模型 Context 概念 | 低；Profile 参数/environment token 少量 tokens（预算 ≤+100） | **低**：3 tools + optional environment；不每轮注入 Profile 全表 | 最低 |
| Runtime 耦合 | 低（现状） | 需 runtime context 生命周期概念 | 中（BrowserSession 租约接入取消/session 结束） | **中**：复用现有 Session 生命周期/取消/持久权威，不新建第二套 | 低 |
| 改动范围 | 小 | 中（CDP only + Safari 缺口） | 中大 | **中大，可分 R3-B0/B/C/D 独立交付** | 小 |
| 数据迁移 | 无 | 无 | 需处理 legacy | **无迁移**：legacy 保留；新目录/配置独立文件；回滚兼容（fixture 验证） | 无 |
| 长期维护成本 | 高（隔离债持续） | 高（协议/平台特化、非持久语义） | 中（清晰，但 Profile 复用需另建） | **中低**：单一 3 工具面、现有 backend 复用、分层清晰、无新服务/crate | 高（问题持续） |

## 3. 为什么不选择其他方案

- **A**：E09 证明共享进程的 Tab ownership 不能防数据跨 Agent 复用（同一 Profile cookies/storage 互通）；P05b 证明父子共享 scope 直接破坏父页面；E05/A 无 Profile 锁；E08/P04 取消/断线影响共享进程。强化 Tab 所有权无法解决 Profile 数据隔离和进程/崩溃隔离。
- **B**：E04 实测 Context 隔离 cookies/LS/IDB 成功、关闭一个不影响另一个、创建 ~2.3ms；但重启同 Profile 后 contexts 为空、`/who` 数据为空（incognito 语义），**不能承载持久 Profile 登录态**；Safari WebDriver 无 Context；同进程崩溃影响全部；持久化需求仍必须 C/D 的目录/实例机制。因此 Context 只能作为未来 ephemeral 合并进程的优化候选，不能作为 R3 主架构。
- **C**：隔离/并发/故障域最强，但缺少 Profile 数据身份与跨 Session 复用语义；持久 Profile 会变成每 Session 进程复制/冲突；需要额外 Profile 模型才能支持手动登录→Agent 复用；直接采用 C 而不再做 Profile 层等于重复设计 D 的子集。
- **E**：只修 cookie flush/激活恢复/弹窗归属等局部 bug 能让当前体验改善，但不满足 5.2 四种 Profile×模式组合、5.4 持久专用 Profile 手动登录复用、5.5 多 Profile、5.6 多 Agent 真正隔离、5.7 恢复语义与 Server 多会话边界；会产生长期隔离债。

## 4. 推荐方案 D 的决策要素

1. **推荐方案**：D（临时默认每 BrowserSession 独立 ephemeral Profile + Instance；持久 Profile 独占 Instance/租约；Session 独立父子 scope；Tab/Ref/Generation 保留并修弹窗/失败语义）。
2. **选择原因**：同时满足 Reliability/Continuity/Autonomy/Efficiency 四目标与产品体验；以真实证据（E01–E09/P01–P07）证明必要且可行；不引入新 Runtime/权限/DB 表/常驻服务/新 crate。
3. **实验证据**：E01 持久数据跨重启；E02 持久数据跨 Headed/Headless（页面不恢复）；E03 独立 Profile 隔离/并行/互不关闭；E04 Context 隔离但非持久；E05 同 Profile 冲突 exit 21/生产删端口文件；P05b 父子共享破坏；E09 弹窗误属/世代失败；E07/E08/P04 取消/断线未知副作用；E06 恢复激活丢失；性能测量 D 的启动/内存/磁盘成本可控。
4. **改动真实 Owner**：`leveler-browser`（Instance/Session/LaunchOptions/优雅关闭/弹窗/epoch/generation）；`leveler-app`/`leveler-tools`（Profile Authority/配置/锁/租约/session 激活/环境 token/生命周期）；Desktop/CLI 产品入口；Server 投影；不新增独立服务。
5. **可复用能力**：R2 discovery/candidate/identity/verification/protocol capability后 negotiation；CDP/WebDriver backends；Refs/Generation 基础；Tab ownership 原则；取消 token；EnvSnapshot env 清理；进程组/JobObject；`TempProfile` 0700/清理；OS flock 原语；Runtime 外部内容标记/恢复/权限。
6. **必须新增**：Profile 配置/元数据/固定根/owner marker/独占锁/降级与渠道绑定；BrowserInstance/Session 租约与多实例协调；ephemeral Profile 生命周期与崩溃清理；Headed/Headed 模式开关与 Host/UI 授权；父/子独立 BrowserSessionId；弹窗结构化 opener 归属；generation epoch/提交语义；优雅 shutdown 等待；取消/未知结果语义；Chat session 激活持久化；Desktop Profile UI 与 CLI 最小命令；Server 共享事实修正。
7. **可删除/替换**：无必须删除的 R1/R2 能力；替换“同项目所有产品共享单一 Profile 目录”为 legacy 兼容保留 + 新绑定模型；替换 Server `resolve(None)` 投影为共享事实 API；不保留单 `Live` 作为跨 Session 架构（可作为每 Instance 内部实现）。
8. **是否破坏 R1/R2 成果**：不破坏。R2 发现/验证/能力协商/身份信任/热配置/Desktop 设置/CLI 诊断全部复用；三工具保留；工具结果外部标记保留；R1 env/进程清理/Tab ownership/拒绝语义/权限修正保留；仅把已证明不足的共享默认与缺陷修补到分层模型。需要保持现有测试/协议断言（例如 `browser_surface.rs` 三项工具）并更新描述/新增可选参数测试。
9. **是否建立重复权威**：不。Profile 配置一个新产品文件；浏览器拥有数据内容；Runtime/App 拥有 session 激活；Host 投影复用 App 可用事实；`leveler-browser` 拥有协议/页面身份；不复制 cookie/DB/第二权限/第二 Runtime/第二锁框架（复用 flock）。
10. **最小可独立交付边界**：R3-B0 三个独立修复（session 激活恢复、优雅 shutdown flush、window.open/autoAttach + adopt/generation）可先合并；R3-B 会话所有权/实例租约/ephemeral；R3-C Profile 配置/模式/Desktop/CLI/模型环境 token；R3-D 恢复/孤儿/未知副作用/Server 约束；R3-E 最终统一验证。每阶段独立分支/worktree/验收/本地 main 集成，不要求一次性完成 D 全部。