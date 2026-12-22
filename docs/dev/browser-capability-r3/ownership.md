# 所有权与权限边界

| 对象 | 权威拥有者 | 规则 |
| --- | --- | --- |
| Candidate / Discovery | `leveler-browser` | OS 只读发现 + manual custom 合并；identity fingerprint 含程序元数据；不接管用户日常浏览器 |
| Named Profile 配置 | Host `leveler-app::browser_profiles`（`<home>/browser/profiles.toml`） | 稳定 `prof_<hash>` id 与 display name 分离；绑定 product/channel/family/candidate_id；legacy 仅引用原目录 |
| Profile 数据目录 | Host 路径规则 + `leveler-browser::environment` | persistent `<home>/browser/profiles/<id>/data`；temporary `<home>/browser/temporary/<id>/data`（关闭释放）；legacy `<home>/state/projects/<key>/browser/profile` 原位不动；ephemeral `<home>/state/browser/ephemeral/tmp_<hash>/data` |
| Profile 占用 | OS flock `profile.lock` + 进程内 Instance 检查 | 同一持久 Profile 只允许一个持有者；冲突 `ProfileBusy`；启动失败/异常退出后锁由 OS 释放；不凭文件存在判断占用 |
| Browser Instance | `Browser.host.instances`（每环境 id 一个 Arc<Instance>） | owner: `SharedLegacy`（旧 API 兼容）/`Session`（Agent scope，含子 Agent）/`Manual`（用户 CLI/Desktop 打开）；closed flag；启动 single-flight 每环境 mutex |
| BrowserSession | 归属 Agent scope 字符串 | top-level = session_id；child = `session_id:agent:<agent_id>`；每个 scope 独立 ephemeral/active env/tabs/selection；子 Agent 结束/会话删除触发 `close_session` |
| Tab | Instance live.tabs：`TabState.session` | ownership 仅来自浏览器结构化 opener → 已 owned tab（或显式 new_tab/navigate 创建）；无 opener 页面保持 unowned；Full/受限查询见 tests |
| Ref / Generation | Instance generation epoch + TabState generation | `commit_snapshot` 成功后递增；失败 snapshot 不推进；实例重启使用 epoch 步长使旧 ref 失效；旧 ref 在 `browser_act`/`select/close` 前校验 |
| Environment Selection | SessionRuntime + durable `<home>/state/browser/session-environments/<fnv>.json` | 保存 `"temporary"` 或 profile id；恢复重校验存在、授权、占用、绑定/版本；缺失不静默回退 |
| Side-effect outcome | `leveler-tools::browser` 结构化输出 metadata | 派发前 `not_sent`；派发后取消/超时/断开 `unknown`；成功 act `dispatched`（未确认）；无自动 replay |
| Profile data deletion | Host `delete_profile_data` | 需 `--confirm`；仅受管理目录；quarantine 后删除；拒绝 symlink；legacy/未知目录不删 |
