# Profile 安全与边界

| 风险 | 控制 | 证据/测试 |
| --- | --- | --- |
| 模型传入任意路径访问本地 Profile | `browser_tab.environment` 只接受 Host-issued id；`environment_id_valid` 拒空/超长/`/`/`\\`/`..`/控制字符，仅 ASCII 字母数字 `-_.`；不允许路径 | `environment_path_input_is_refused_before_any_browser_launch`；browser tool 单测 |
| 越界读取/删除宿主目录 | managed profile 根必须是真实目录并 canonicalize；container/data/lock 拒绝 symlink；legacy 校验 hidden marker 与 project 目录边界；删除仅对已知受管理目录做 quarantine，递归删除不跟随 symlink | `environment.rs` 单测；r3d / CLI / Desktop 验收 |
| 权限过宽/跨用户访问 | managed 目录 0700、owner marker/锁文件 0600（`leveler_core::private_fs` / OpenOptions mode）；owner marker 不含 cookies/密码/页面数据 | 单测 + 实际 profile 权限检查 |
| 同 Profile 并发写入 | 启动前对 `profile.lock` 真实 `fs2::try_lock_exclusive`；冲突返回 `ProfileBusy`，不启动、不删除 DevToolsActivePort、不 KILL 已有浏览器；metadata 只作展示 | r3b persistent exclusive；r3d cross-process SIGKILL release；P10；CLI+Desktop conflict |
| 残留锁/假占用 | 锁由 OS 持有，进程崩溃/退出即释放；启动时只清标记+无锁 stale ephemeral；persistent/legacy 不自动清理；旧 PID 不用于杀进程 | r3d orphan guard + cross-process lock test；r3b crash test |
| 接管用户浏览器/真实 Profile | 只驱动 OS 发现或用户配置 candidate 的隔离 profile；不读取/复制用户日常 Profile；不按名称批量杀进程；进程组/孤儿守卫只针对本轮 spawn 的 pgid | `browser_child_env` 既有隔离；R2/R3-B0 tests；r3d unrelated sleep 存活 |
| 删除 legacy 数据 | `remove_profile_config`/`delete_profile_data` 显式保留 legacy 原目录；CLI/Desktop 语义分离并提供二次确认 | Desktop acceptance；CLI acceptance；browser_profiles 单测 |
| 错误/日志泄漏 | Profile 路径不进入模型工具输入；错误经中性文案；锁 metadata 过滤控制字符并截断；Provider API key 仅 env，不写入证据/脚本 | provider 证据只含合成数据；`lock_owner_label` |
| 未知网页副作用 | `not_sent` / `unknown` / `dispatched` 结构语义，无自动重放；不凭按钮文案/标题判定重试 | `r3d_side_effect_integrity` 真实测试；P12/P13 |
| 跨租户（Server） | Server Mode 继续单租户约束：每 instance 独立 home/workspace 锁；同 Server 内 per-session ephemeral 隔离；多租户需独立 Server 进程/home；无 HTTP 路径管理接口 | R38；SERVER_MODE 文档 |

## 剩余风险

- 旧版项目 Profile 目录由历史版本创建，无法确认 Leveler owner marker；仅允许用户显式 `enable-legacy` 引用，不做自动清理/迁移。
- Browser 进程自身可能生成大量缓存/登录数据；本轮不实现任意网站数据最小化。
- macOS 上 Unix orphan guard 依赖宿主可启动 `/bin/sh` 守卫；非 Unix 依赖既有 JobObject/进程树，Windows 真机异常退出仍归 R4。
- 锁定 metadata 是诊断信息而非裁决依据；第三方直接占用（非 Leveler）只能通过 flock 冲突被发现，不能识别其进程身份。
