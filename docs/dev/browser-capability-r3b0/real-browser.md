# 真实浏览器验收

环境：macOS 27.2 arm64，Chrome for Testing 159.0.8154.112，隔离临时 Profile 与本地 127.0.0.1 合成站；未触碰用户真实 Profile/Cookie。证据：`evidence/real-browser-suite.txt`、`evidence/graceful-20rounds.json`、`evidence/performance.json`、既有 `acceptance`/`r2_real_browser` 运行记录。

## 矩阵 B01–B30

| ID | 场景 | 状态 | 证据/说明 |
| --- | --- | --- | --- |
| B01 | 零配置浏览器自动发现 | PASS | Server/CLI 无 `[browser]` 配置发现 Chrome for Testing 并真实驱动（P01/P02/P08；`capability_fact` 默认 `chrome-for-testing:6b400d65`） |
| B02 | 正常启动 | PASS | r3b0 real 全部 + acceptance 12/12 |
| B03 | 页面导航 | PASS | P01/P02/P03/P04/P08/P09/P10；acceptance b1/b3 |
| B04 | Snapshot | PASS | 0.91ms 中位；P01–P10 |
| B05 | Fill / Select | PASS | acceptance b2（Fill+Select+Click）；P01/P02/P10 Fill；Select 真实 accept b2 |
| B06 | Click | PASS | 20 轮 window.open、Mark/Finish/multi 等；acceptance b1 |
| B07 | 表单提交 | PASS | P01 turn2 服务端 POST name=ada 恰 1 次；P02 3/3 POST 一次；P10 POST openbrowser 一次 |
| B08 | Console | PASS | acceptance inspect console；popup 上点击 Emit 后 Console 含 `popup-console-WIN` |
| B09 | Page errors | PASS | acceptance；popup PageErrors 含 `popup-page-error-WIN` |
| B10 | Network | PASS | acceptance 含 200/失败请求；popup Network 含 `/api?from=WIN` status 200 |
| B11 | Screenshot | PASS | acceptance `screenshot_returns_a_png`（PNG 真图） |
| B12 | 多 Tab | PASS | acceptance tabs；P04 list/new/select；r3b0 并发两 tab |
| B13 | Stale Ref | PASS | acceptance b3；unit 导航/重启/断线/关闭；真实失败 snapshot 前后对照 |
| B14 | target=_blank | PASS | r3b0 window suite `Open Blank` 新 Tab 归属与加载 |
| B15 | window.open | PASS | **20/20** 点击成功，最大 33ms；旧基线 15s 冻结 |
| B16 | 异步 Popup | PASS | `/async-popup` 150ms 后创建；tabs 轮询归属 A；真实 `r3b0_popup_ownership` B delayed 300ms 归 B |
| B17 | 不同 Session Popup 归属 | PASS | A 点击不收养 B 延迟 popup；子 popup 归 B；外部无 opener 页面 unowned（Full 可见、scoped 拒） |
| B18 | Snapshot 失败保留有效状态 | PASS | `/patch` 失败后旧 ref 点击 OK 成功、gen 不推进；succeeded snapshot gen+1 |
| B19 | Snapshot 过程中导航 | PASS | 慢快照（400ms 阻塞）并发 navigate 串行完成，旧 ref stale，后续 snapshot 成功 |
| B20 | 同 Profile 启动冲突 | PASS | 3 次顺序冲突 + 并发 race：ProfileBusy、A 端口字节不变、A 可用、关闭后可重启、0 残留 |
| B21 | 持久 Cookie 跨重启 | PASS | **20/20** 服务端 `/who` 收到 `r3b0_sid=<每轮唯一标记>`；页面 cookie 显示；无跨轮污染 |
| B22 | LocalStorage / IndexedDB | PASS | **20/20** 各自保留每轮随机标记 |
| B23 | 浏览器正常关闭 | PASS | 20 轮 avg 56.4ms max 71ms；perf 中位 157.1ms（加载页面后 3 样本）；0 残留 |
| B24 | Browser 关闭超时 | PASS（故障注入） | unit：grace 到期→SIGTERM 到期→SIGKILL，有界返回、主+后代 0 残留、幂等；正常真实关闭未触发升级 |
| B25 | 浏览器任务取消 | PASS | acceptance cancel（302.68ms 结束，会话 reusable 7.39ms）；P09 Server cancel/后续成功；popup 创建取消点击后不冻结 |
| B26 | Browser 连接异常断开 | PASS | acceptance `killing_the_browser_is_reported_as_a_disconnect`（status Disconnected，旧 ref 拒绝）；P06 启动失败如实报错 |
| B27 | 无关浏览器/进程保持存活 | PASS | acceptance shutdown 11→0 且 unrelated 存活；unit cancelled launch/failed launch 保留 unrelated |
| B28 | Profile 资源正确释放 | PASS | 每轮/每测试后带 Profile Chrome 进程 0；flock 释放后同 Profile 可重启 |
| B29 | 开放候选通用 CDP | PASS | `r2_real_browser`（neutral wrapper → product None，verification live reuse、page ops）；P10 真实 Provider 开放候选 r3b0-open 填表提交；Server dynamic-browser 场景 |
| B30 | 真实 Server 能力查询 | PASS | `server-capability-scenarios.json` + P08（字段与实际工具/页面一致） |

## 重复与故障实验

- **Cookie 20 轮**（`graceful-20rounds.json`）：每轮独立随机合成标记，登录→服务端确认携带 cookie→生产 graceful shutdown→确认旧进程/后代 0→同 Profile 重启→服务端确认 cookie+页面 local/idb；20/20 全保留；shutdown_ms 46–71 平均 56.4。
- **window.open 20 轮**（suite）：每轮导航页面→snapshot→click Open Window→popup snapshot 含 payload→原 tab Mark 仍生效→close；最大 click 33ms，无 15s 冻结、无 pending 残留、无重复 Target。
- **Popup 归属**：unit 固定点链 + 真实双 Session 延迟/子 popup/孤儿/取消；无标题/URL/时间猜测（测试页 URL/标题不作为归属依据）。
- **Snapshot 并发/失败**：unit + 真实；旧 ref 安全边界保留。
- **Profile 冲突**：顺序 3 次 + 并发 2 次 race；A 端口内容逐字节不变；0 残留。
- **故障样本**：慢 flush 脚本、忽略 TERM 脚本、启动即退 21、握手失败、stale port 文件、启动失败后锁释放、已退出浏览器 shutdown（32ms，0 残留）。

## 未验证/边界

- Safari 真实运行未测（`NOT_TESTED`，未改系统 Remote Automation 设置）。
- Windows/Linux 实机未测（`DEFERRED`）；代码遵守既有 Unix/Windows process group/Job Object/文件锁路径，workspace check/clippy 覆盖编译。
- 本机无独立 Brave/Edge/Google Chrome 产品二进制：第三方回归使用 CFT wrapper 配置为开放候选（验证非固定产品枚举/通用 CDP）；独立 Brave/Edge 真机 `BLOCKED/NOT_TESTED`，不由 CFT 结果外推。
- 强制 SIGKILL 不保证数据 flush（不属于正常关闭保证）。
