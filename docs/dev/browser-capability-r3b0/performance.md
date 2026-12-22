# R3-B0 性能与效率对照

测量环境：同机（macOS arm64，Chrome for Testing 159.0.8154.112，release 二进制见 source-identity），独立临时 Profile，本地 fixture。浏览器生产路径探针 3 样本（`evidence/performance.json`，测试 `r3b0_performance_probe`）；CLI 启动 20 次（`cli-startup.json`）；真实浏览器 20 轮（`real-browser-suite.txt`、`graceful-20rounds.json`）。非生产全栈端到端基准；R2 历史参考为同仓库报告数值。

| 指标 | R3-B0 实测 | 对照/说明 |
| --- | --- | --- |
| CLI 启动（`leveler --version`） | 中位 **8.19ms**（7.48–9.86ms） | R2 参考 ~8.95ms；旧安装版同机 7.50ms（不同 commit，仅参考）；无新增启动依赖 |
| Browser discovery / capability_fact | 中位 **78.8ms**（3 样本首次） | 读 OS 元数据一次；不执行浏览器；每轮组合/GET capabilities 一次刷新，不在每协议调用/每工具扫描 |
| 首次 navigate（含启动+验证+导航） | 中位 **547.7ms**（518–559ms） | R2 参考 526–646ms；无回归 |
| 普通 Snapshot | 中位 **0.77ms**（0.52–2.91ms，15 次） | 每 Tab 串行 lease 未引入可见等待 |
| 失败 Snapshot 后恢复 | 0 额外错误重读；旧 ref 直接可用 | 旧版失败推进 generation 迫使重新 snapshot（增加工具调用/上下文） |
| `window.open` 点击 | 中位 **30.0ms**（22.8–32.8ms）；20 轮最大 33ms | 旧版 15s 超时冻结 + 后续操作全阻塞；修复后无超时/无 pending |
| Popup 原页继续点击 | <10ms（同流程 Mark） | 修复前 5s 输入节流（探针发现）→ focus emulation 消除 |
| Popup 归属发现 | 同步/延迟均 1 次 tabs/reconcile；无重复 Target | 不按标题/URL 猜测 |
| 同 Profile 冲突检测 | 中位 **85.1ms**（78.8–94.3ms） | 旧版 ~420ms 才以 LaunchExited 失败且破坏端口文件；现快速结构化 ProfileBusy |
| 正常关闭（含响应+退出+回收） | 中位 **70.0ms**（59.3–166.5ms）；20 轮 avg **62.4ms** max 94ms | 旧版强制 SIGTERM+200ms SIGKILL 约 205ms 且丢 Cookie；新增加有限等待真实 flush（依数据量/磁盘，非固定 sleep），数据完整性优先 |
| Browser 工具数量 | **3**（`browser_tab/act/inspect`） | 未新增工具/必填参数/新协议 |
| 首轮工具/ Schema | 默认 10 tools / 2996；enable browser 后 13 tools / 3900，loaded_schema_tokens **904** | 与 R2 参考 904 一致；无每轮重复注入/重复激活 |
| Server 首轮 Schema | 11 tools / 3617；enable 后 14 tools / 4520 loaded 903 | 仅既有 `request_user_input` 差异；三工具不变 |
| 真实 Provider Token/上下文 | 见 real-provider.md；恢复首请求增量仅 Browser 904 tokens，无重复上下文 | 未通过每轮注入/提示词提升通过率 |
| Browser 进程残留 | 所有场景 0 残留；unrelated 保持 | 含 20 轮 cookie、冲突、取消、断连、失败启动 |

## 成本与取舍

- 正常关闭比旧强杀路径多等待真实进程退出与 flush（本机 50–170ms）；换来 20/20 持久 Cookie 完整。强制/超时路径有界升级并回收，不无限等待。
- `window.open` 修复移除无用 browser-level autoAttach，并在首次 attach 增加一次 focus emulation 协商（失败忽略）与显式 attach 原有五域 enable；真实首导航仍与 R2 参考同区间。
- 每 Tab 串行只影响同 Tab 并发；不同 Tab 并行（真实双 Tab 并发 popup 成功）。
- 未发现无效 token/重复读/额外浏览器扫描；未以性能为由放宽 stale/DOM 校验。
