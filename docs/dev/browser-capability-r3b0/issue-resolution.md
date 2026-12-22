# R3-B0 问题台账

| ID | 历史证据 | 当前复现（Red） | 根因 | Owner | 修复 | Red | Green | 真实验收 | 状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| B0-01 同 Session 恢复激活丢失 | R3-A E06/E06c/P02 | `red-app-resume.txt`：新进程恢复首请求仅 10 tools，无 `spawn_agent` | Chat Session 激活只在 `Application.capability_activations` 内存 map；恢复无持久来源 | Runtime/Coding Session 持久权威（`leveler-storage` + `leveler-agent` capability cell + `leveler-app` 组合） | `session_capabilities` 表（迁移 0073）；`SharedCapabilityActivation` 绑定 Session store，enable 先持久后激活；每轮恢复时在首个请求前加载；可用性/权限仍每轮重算 | FAIL | PASS（agent 4 项、app 6 项、storage 迁移测试） | P02 3/3 组首请求含 3 Browser 工具；2/3 模型未调用 enable，g2 模型在旧 Tab 懒启动报错后自行调用 enable（首请求已暴露工具），3/3 真实提交成功 | **CLOSED** |
| B0-02 关闭竞态丢持久 Cookie | R3-A E01/P07（raw 2/4 丢） | `red-browser.txt`：8/8 轮生产关闭后持久 Cookie 丢失；R3-A 历史 2/4 | `Browser.close` 后立即 `killpg(SIGTERM)` + 200ms `SIGKILL`，抢在 Chrome flush 之前 | `leveler-browser` 进程生命周期 | 关闭新操作闸门→`Browser.close`→等待自然退出（5s 预算）→SIGTERM 2s→SIGKILL 1s→仅清理本进程组残余后代；幂等；失败路径强制终止 | FAIL | PASS（unit slow-flush/escalation/idempotent/already-exited；真实浏览器套件） | 20/20 持久 Cookie/LS/IDB 保留；P05 真实 Provider 保留；20 轮平均 56.4ms / 最大 71ms | **CLOSED** |
| B0-03 window.open 冻结 | R3-A E09b/P04 | `red-browser.txt`：点击 `window.open` 6s 超时（实际 15s） | Chrome 159 浏览器级 `Target.setAutoAttach(flatten)` 使新 popup target 等待客户端从未发送的 debugger resume，阻塞 opener `window.open` 与后续 Input/Runtime | `leveler-browser` CDP | 移除浏览器级 autoAttach；显式 attach 首次使用时建立会话/启用 Page/Runtime/DOM/Log/Network；`Emulation.setFocusEmulationEnabled` 解决后台页输入 5s 节流；保持观测 | FAIL | PASS（unit + 真实浏览器 20 轮、target=_blank、同步/异步/multi/self-close/iframe/blocked/cancel、观测） | 20/20 点击成功最大 33ms；Console/Network/PageErrors 在 popup 上有效；P03 真实 Provider 成功 | **CLOSED** |
| B0-04 Popup 误归属 | R3-A E09 / R0 I-15 | `red-browser.txt`：A 点击收养 B 的延迟 Popup `tab-4` | `adopt_new_tabs` 把任意未知 tab 无条件归当前点击者；`sync_targets` 丢弃 openerId | `leveler-browser` session/cdp | CDP 保留 `openerId` 与近期关闭 target 的 TabId 映射；Browser 仅通过 opener 链归属；无证据/未知 opener 保持 `session: None`（unowned），仅 Full 可见；session active 只指向自有 tab | FAIL | PASS（unit opener 链/他人延迟 popup/unowned/own popup；真实跨 Session 测试） | 延迟 Popup 归 B；子 Popup 归 B；孤儿无归属；跨 session ref/tab 被拒；P03/P04/P07 正常 | **CLOSED** |
| B0-05 Snapshot 失败推进 Generation | R3-A E09 / R0 I-14 | `red-browser.txt`：失败 snapshot 后旧 ref `RefStale(2→3)` | `snapshot` 先 `bump` 再调用后端；snapshot.js 先清 DOM 再遍历；无每 Tab 串行 | `leveler-browser` session/js | 每 Tab 串行 lease；两阶段 prepare/commit（snapshot.js 仅计算并挂 pending，commit_snapshot 校验 generation/元素连接后才写 DOM）；仅成功后提交 generation；失败/超时/取消不 bump、DOM 保持旧标记；每实例 generation epoch 防重启复用 | FAIL | PASS（unit 失败/并发/导航/重启/断线；真实浏览器失败/并发/慢快照导航/关闭/重启） | P02 等真实任务无异常；旧 ref 失败后可用；成功新 snapshot 后旧 ref stale；重启 epoch 生效 | **CLOSED** |
| B0-06 Server 能力投射不准 | R3-A 源码审计 I-07 | `red-server-capability.txt`：default=edge 缺失但 Chrome 可用时 `available=false`；开放候选默认不可用 | `/v1/capabilities` 使用 `Browser::resolve(None)`（product-only）与 App `has_supported_candidate \|\| live` 双规则 | `leveler-browser` 共享事实 + `leveler-app` 组合 API + `leveler-server` 投影 | `Browser::capability_fact` 单一投影；App `browser_capability_fact`；turn 组合与 Server 共用 `tool_available`；保留兼容字段 + 新增区分字段；原因脱敏 | FAIL | PASS（browser unit 4 项 + server projection unit + server lib/host） | 真实隔离 Server 场景 1/2/3/4/7/8/9/10 + 真实 Provider 工具调用与页面结果；5/6 用确定性 DiscoveryInput/JSON 单测（本机无法隐藏系统 Chrome） | **CLOSED** |
| B0-07 第二实例破坏 DevToolsActivePort | R3-A E05 | `red-browser.txt`：第二启动失败且 owner `DevToolsActivePort` 变为空 | 启动前无条件删除 profile/DevToolsActivePort，且在无锁下触碰文件；冲突仅为裸 `LaunchExited` | `leveler-browser` 启动 | `profile.lock` 独占 flock 先于所有 profile 文件操作；保留旧端口文件并等待本轮 endpoint 内容变化；exit 21/ProcessSingleton 映射结构化 `ProfileBusy`；失败释放锁、不清理 profile 数据 | FAIL | PASS（unit busy 不动端口/不 spawn、stale 不误认、exit21 映射、失败释放锁；真实顺序+并发冲突） | 3 次顺序冲突 A 端口不变且持续可用；并发二选一独占；关闭后可重启；0 残留 | **CLOSED** |

## 逐项验证层级

| 层级 | B0-01 | B0-02 | B0-03 | B0-04 | B0-05 | B0-06 | B0-07 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 已复现 | 是 | 是 | 是 | 是 | 是 | 是 | 是 |
| 已定位根因 | 是 | 是 | 是 | 是 | 是 | 是 | 是 |
| 已修复 | 是 | 是 | 是 | 是 | 是 | 是 | 是 |
| 已自动化验证 | 是 | 是 | 是 | 是 | 是 | 是 | 是 |
| 已真实验收 | 是（Provider） | 是（20 轮+Provider） | 是（20 轮+Provider） | 是（真实浏览器+Provider） | 是（真实浏览器） | 是（真实 Server+Provider） | 是（真实 Chrome+Provider） |
| 已提交/集成/清理 | 由最终 commit/main 见 [final-gates.md](final-gates.md) | | | | | | |
