# B0-07 — 同一 Profile 第二实例保护

## 根因

`CdpBackend::launch_with_metadata_block` 在 spawn 前 `create_dir_all` 后立即 `fs::remove_file(profile/DevToolsActivePort)`，未持有 Leveler 级锁；同 Profile 第二 CodeLeveler 进程因此删除第一实例的启动文件，随后 Chrome 自身 SingletonLock exit 21，只表现为裸 `LaunchExited` 并带 profile 路径 stderr。

## 修复（最小锁，不提前实现 R3-B/C Profile Registry）

1. `ProfileLock::acquire(profile_dir)` 使用 `fs2::FileExt::try_lock_exclusive` 锁 `<profile_dir>/profile.lock`（0600）；失败返回结构化 `BrowserError::ProfileBusy`（message 不含 profile 路径）；非竞争错误为 `ProfileUnavailable`。锁在 `CdpBackend` 整个实例生命周期持有，Drop/退出释放；OS 在进程死亡时释放 flock。
2. 顺序：`create_dir_all` → **acquire flock** → 读取已有 `DevToolsActivePort` 作为 baseline（**不删除**）→ spawn → `wait_for_devtools` 只接受内容与 baseline 不同的新 endpoint（文件不存在 baseline 任意合法新内容）；等待循环先观察子进程退出 → 若 `exit code 21` 或 stderr 含 `SingletonLock`/`ProcessSingleton` 返回 `ProfileBusy("another browser process is already using this profile")`，不泄露 profile 路径；其他退出保留脱敏 `LaunchExited`。
3. 不删除 Chrome `SingletonLock`/profile 数据；失败仅回收本轮子进程组并释放锁；不自动连接未知/旧调试端口；不自动清理/复制 Profile；无固定 sleep。
4. `BrowserError::ProfileBusy` 新增 variant/kind/Display；verification_failure 映射为 EnvironmentError retryable。

## 验证

| 测试 | 结果 |
| --- | --- |
| unit `second_launch_on_held_profile_is_busy_and_never_touches_port_file` | PASS：ProfileBusy，owner 端口文件内容不变，未 spawn |
| unit `process_singleton_exit_is_reported_as_profile_busy` | PASS：exit 21+stderr → ProfileBusy，消息无路径；失败释放锁 |
| unit `stale_port_file_is_not_read_as_this_launchs_endpoint` | PASS：baseline 相同内容被忽略，超时而非误连，文件未改 |
| unit `failed_launch_releases_the_profile_lock` | PASS |
| 真实 `r3b0_same_profile_conflict_preserves_owner` | PASS：A 启动后 3 次顺序第二实例 `ProfileBusy`，A `DevToolsActivePort` 字节不变，A snapshot/navigate 正常，第二实例 0 进程；A 关闭后同 Profile 新实例 C 成功；另同 Profile 并发启动（tokio join）恰好一成功一 ProfileBusy，关闭后 0 残留 |
| Red（`evidence/red-browser.txt`） | 基线第二启动后 owner 端口文件变空（`left: ""`），错误为 LaunchExited 含本地路径 |
| 真实 Provider P07 | 进程 A 持 Profile 加载 `/hold` 时进程 B 同 workspace 启动：B 工具结果 `browser profile busy: another browser instance is already using this profile`（模型按原文报告失败，无页面请求）；A 在 B 冲突/退出期间保持存活并成功完成 `Held`；最终 0 Chrome 残留（`evidence/p07.json`） |

## 边界

- 本轮不实现跨进程 Profile Registry/租约编排/多实例服务/R3-B 架构；flock 是唯一新增协调事实。
- 外部（非 Leveler）Chrome 忽略 flock 时：不删除端口文件、不删除 Chrome SingletonLock、不连接基线旧端口；若触发 ProcessSingleton 映射 ProfileBusy；崩溃孤儿持有 Chrome 锁时表现为 ProfileBusy，恢复策略留 R3-D。
- 正常零配置 Profile 使用不受影响（真实浏览器套件、P01–P10 全通过）。
