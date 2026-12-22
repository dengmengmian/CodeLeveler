# Session Resume 与连续性

## 恢复事实

- **Capability 激活恢复（R3-B0 保持）**：`session_capabilities` 持久化激活；新进程恢复同一 Session 时，首个 Provider 请求即暴露 Browser 能力与三个工具，不要求用户手动 enable。`browser` 仍不自动启动，首次 `navigate` 才懒创建实例。
- **环境选择恢复**：持久化 `<home>/state/browser/session-environments/<fnv>.json`（`"temporary"` 或 profile id）；恢复时重新验证配置存在、授权、绑定与占用；不可用时明确失败，不静默切到其他账号环境（详见 [session-isolation.md](session-isolation.md)）。
- **页面/实例不跨进程恢复**：旧页面、Tab、Ref 不持久化；新进程首次操作如仍引用旧 tab 会得到明确“未启动/无 tab”错误，模型可重新 navigate；不伪造旧浏览器连接。
- **同进程多轮**：Server/CLI 同 Session 跨 Turn 复用同一实例/Tab/Ref；不重复启动/不重复登录；长任务复用由 P20 验证（1 次 main launch）。

## 证据

- P11（CLI 跨进程 resume）：run1 `capability enable → navigate /form → snapshot → fill ada → snapshot`（未提交）；新进程 `--resume <session_id>` run2 首工具为 `browser_tab snapshot`，**未调用 capability enable**，因页面不在而重新 navigate/fill/click，服务端恰 1 次 POST `name=ada`，页面 `SAVED`。`evidence/provider/P11.json`。
- P02/P17（Server 同 Session）：两轮共享同一 Server Session/浏览器实例；P17 SSE 断开重连后继续点击 Save，服务端 1 次保存，`last_sequence` 前进，capabilities 前后均含 browser 事实。
- R3-B0 恢复测试与 `capability-resume` 证据保持通过（见 [regression.md](regression.md)）。
- R3-B0/本轮 R3 测试：`r3b_default_ephemeral_is_per_session_and_reuses_within_session`、`r3d_session_environment_selection_persists_and_is_revalidated`；R3-B0 capability turn scope 恢复测试在 workspace gate 中通过。
