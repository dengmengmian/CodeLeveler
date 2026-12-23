# Profile 生命周期

## 分类与目录

| 类型 | 目录/标记 | 关闭/释放行为 |
| --- | --- | --- |
| Ephemeral（默认，每 Agent scope） | `<home>/state/browser/ephemeral/tmp_<hash>/`，`owner.json` 标记，0700/0600 | 实例关闭/scope 结束时清理数据与 container；启动仅清扫标记且无锁的 stale ephemeral |
| Temporary（配置的命名临时环境） | `<home>/browser/temporary/<id>/{owner.json,data,profile.lock}` | 释放时删除 `data`，保留容器 marker 与配置；下次打开重建数据 |
| Persistent（配置的命名持久环境） | `<home>/browser/profiles/<id>/{owner.json,data,profile.lock}` | 优雅关闭/取消/Runtime 重启/升级/启动失败后数据保留 |
| Legacy（R3-B0 前项目 Profile） | `<home>/state/projects/<key>/browser/profile` 原位不动 | 不自动导入/复制/重命名/清理；`enable-legacy` 仅显式引用原目录 |

## 生命周期动作

- 创建：`profiles create` 校验 name/binding/mode/kind，分配稳定 `prof_<12hex>` id，创建受管理容器/marker。
- 修改：`profiles update` 可改显示名、模式、binding、Agent 可见性；显示名改变不改变 id；禁止 Safari+Headless。
- 打开：CLI/Desktop manual open 使用 `InstanceOwner::Manual`，记录 owner 标签，Headed 等待窗口关闭/Ctrl+C 优雅关闭，Headless 验证启动后关闭；Agent 使用 `InstanceOwner::Session` 按需启动。
- 占用：列表/状态通过真实运行时实例 + 跨进程 flock 探针显示 closed/starting/in_use/busy/invalid；Shell owner metadata 仅诊断。
- 移除配置：`remove` 只读 profiles.toml 修改，不删数据；若移除默认则回退 `ephemeral`。
- 删除数据：`delete-data --confirm` 要求二次确认；仅删除受管理目录的 `data`（quarantine + 安全删除），保留 marker/配置；未确认 exit 2；legacy 内容拒绝删除/保留原位。
- 历史启用：`enable-legacy --project <key> [--name] --browser ...` 校验隐藏项目标记 `.repository-root`、canonical 路径与项目目录存在，仅新增引用。

## 真实验证

- `r3c_manual_open_lifecycle_binding_and_version_guards`：manual headed 打开 → Agent ProfileBusy → 同模式复用 → 切模式需显式 restart/拒绝 → 关闭后 0 进程数据保留 → Headless 重开真实 flag → 显式 headed restart → 模拟用户 KILL 后状态检测 Closed 并可重开 → 绑定/通道/降级错误 → 升级 observer。
- `r3c_configured_temporary_profiles_clean_data_on_release_but_keep_config`：Agent 关闭与 manual 关闭都删 data、保留 marker。
- `r3c_persistent_cookie_20_rounds_and_mode_switches_10_each`：20 轮正常关闭后持久 Cookie/LS/IDB 保持；10 轮 Headed→Headless 与 10 轮 Headless→Headed 真实验证；Session Cookie 关闭后为 none。
- `r3c_two_persistent_profiles_isolate_accounts_for_10_concurrent_rounds`：Personal/Business 同站并发 10 轮、关闭一实例另一存活、无跨账号泄漏。
- CLI 验收 11 步（`evidence/cli/cli-acceptance.json`）：create/list/show/update/set-default/set-ephemeral-mode/open headless/open headed + SIGINT 关闭/remove 保留数据/按已移除 id delete-data/delete-data 需确认/legacy 原位启用/清理。
- Provider P06/P07/P08/P09/P20：合成登录、跨新进程复用、Headed→Headless、双账号、长任务复用。
