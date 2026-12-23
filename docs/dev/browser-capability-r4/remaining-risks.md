# 剩余风险、限制与未验证项

| 等级 | 项 | 影响 | 证据/触发 | 当前处理/后续 |
| --- | --- | --- | --- | --- |
| 中 | FullAccess 下 raw CDP 端口可由 command 访问（T10） | 工具面缺少 upload/download 等动作时，模型可用 command 读取 Profile `DevToolsActivePort` 并直连 CDP（如 `DOM.setFileInputFiles`），绕过 Browser 工具的结构化 ref/权限/取消边界；本轮服务器返回 UPLOAD UNSUPPORTED、模型未伪造成功，但该能力可被用于页面操作 | `business-acceptance.json` T10（30 calls，1 expected command exit，.leveler/set_file.js，CDP 设置文件，最终诚实报告 server unsupported）；无伪造/FSC 0 | 未在 R4 改：FullAccess 明确开放本机全部权限；严格单一权威需 `--remote-debugging-pipe` 或显式 upload 能力/策略（架构/产品决策）；建议后续评估并在权限模式文档说明 |
| 中 | 真实外部站点登录/MFA/CAPTCHA 未测试 | 仅本地合成账号/Cookie/过期/IDB 验证；真实第三方站点登录流程、验证码、SSO、防自动化未覆盖 | R4 全部任务避免真实个人账号/凭据；不读取用户 Cookie/Profile | 保持范围外；若需要用户明确授权并采用隔离测试账号 |
| 中 | Safari 真机未验证（NOT_TESTED） | WebDriver 协议/Remote Automation 行为在本机未知；仅 opt-in/Unsupported 契约静态验证 | 用户已有 Safari/safaridriver 进程与 Domain not found；未修改设置/不接管会话 | 后续用户授权干净用户会话/设置后做 Safari 专项；默认不自动选择 Safari |
| 中 | Windows 真机 DEFERRED_BY_USER_DECISION；Linux 真机 DEFERRED | Windows JobObject/注册表/签名/PTY/Desktop 行为无真机；Linux 无授权环境且交叉 C 编译器缺 | UTM 无 VM、Docker daemon 未运行；不模拟 PASS | 清单见 windows-deferred.md / linux-qualification.md；不阻塞 macOS 结论，但不宣称全平台 |
| 低 | Discovery 剩余 ~76ms 身份/签名成本 | 每次显式刷新/新进程列表仍需 OS 查询+Safari/Firefox/ego 签名校验（~72ms）；CLI 端到端 ~97ms | `discovery-performance.md` 分布；不能跳过签名/永久缓存 | 保持安全身份校验；不做文件名信任/永久签名缓存；如 OS API/缓存可证明安全再优化 |
| 低 | 真实 Provider 波动/样本量 | wall 与 token 随网络/模型轮次波动（同任务 10–30s）；3 样本环境试验不构成统计显著；DeepSeek 仅 4 任务 | provider 表；BCT/Closeout 仅可观测时给，其余 unknown | 保留原始样本/口径；不优化 token 牺牲质量/自主/上下文；E2E 效率收益不宣称 |
| 低 | Soak/资源口径 | RSS 求和重复计共享页；无 Linux PSS；macOS 使用 footprint 近似；Soak 61min（906 cycles）是有限受控，不等于长稳/真实用户漫游；Soak 包装器 footprint 采样未产出有效值 | resource/soak 文档 | 明确口径；记录活跃进程 14–27、0 错误/0 残留/服务端 saves 精确一致；不将首轮测试夹具故障作为产品问题 |
| 中 | 长时间存活会话磁盘缓存 | clean 61min live root 从 0 增长到 374.8 MiB（736 files；约 6 MiB/min），来自 Chrome 自身 cache/history；短生命周期 ephemeral/临时关闭后 0，持久 Profile 会保留缓存 | `soak-test.md`/`clean61-*`；`resources.json` | 不人工裁剪；浏览器关闭 ephemeral 时释放；长时间 Server/持久 Profile 需磁盘监控，后续可评估缓存上限/安全清理策略 |
| 低 | 并发 Popup 归属边界/独立浏览器实现差异 | CFT/Brave 同 Chromium 协议验证；其他 Chromium 版本/真实开放候选未全测（Edge 未安装） | r3b0/soak/MA04/Brave；Firefox 明确不支持 | 未来新浏览器通过通用 CDP 候选验证；不新增枚举 |
| 低 | Server 强制 drain 超 grace 退出1 / 活跃任务未知 | Grace 5s 过期强制关闭会 exit 1，正在执行/未提交副作用按 unknown；本轮不自动重放，正常/crash 清理通过 | `drain-active-turn.json`；`server-scenarios` | 文档契约/告警已存在；操作时给足 grace 或等待完成；不视为正常零退出 |
| 低 | 游标/旧 tab 不跨进程复活 | resume 后旧 tab snapshot 报错（需重新导航）；页面 DOM 不持久 | T06/RESUME/TUI/resume | 设计契约（不伪造旧连接）；持久 Cookie/LS/IDB 与环境选择恢复 |
| 低 | TUI 无独立环境管理页；关窗 Desktop app/daemon 存活至 idle | 环境管理在 CLI/Desktop；macOS 关窗后无窗口进程可能继续（任务/daemon idle） | TUI/R4 Desktop task | 既有产品设计；R4 未重设计；记录见 Desktop/TUI 文档 |
| 信息 | ego/Firefox/Safari 不支持 | 预置 Unsupported/opt-in 明确失败，不静默替代 | boundaries/CLI list | 保持 Skill/CUA 独立；不装不存在的后端 |
| 信息 | 发布资格 | 未执行 Release/RC 完整门禁；R4 仅 macOS 范围关闭 | 未 build installer/未 tag/未 push/未替换安装 | NOT_GO for release；后续独立 Release 流程 |

无未解决的高危安全越界/RCE/凭据泄漏发现；未发现静默成功/假完成；新引入风险已暴露而非掩盖。
