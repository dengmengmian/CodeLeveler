# R5.1 功能保留

## 保留策略

MindSpace UI V1 没有重新实现 Usage/Backup/Restore/Cutover/Health 状态机。`maintenance-view.mjs` 在次级 Rail 入口「设置与维护」下复用现有 `knowledge.mjs` 的 embedded 投影（新增 `embed(container, tabId, tabs)`、`refreshEmbedded()`、`setSpace(spaceId)`），按三个维护分类展示 R5.1 原有真实能力；旧聊天内嵌知识页不再挂载，但模块保留给嵌入维护视图与状态计数使用。

| 次级 Tab | 原 R5.1 能力 | 新入口 |
| --- | --- | --- |
| Token 与成本 | Usage 区间/按 lane 统计/请求数与 token/成本缓存等 | Rail 设置与维护 → 默认 usage / 首页非活跃引导按钮 |
| 备份与切换 | Query status/cutover 预检、创建备份、校验、恢复预检与 apply、启用 MindSpace、回滚 Legacy Memory、Legacy/MindSpace 数据保留说明 | Rail 设置与维护 → 备份与切换；首页非活跃卡片 |
| 健康与设置 | Watcher/Health、自动提交设置、布局迁移预检/应用等维护交互 | Rail 设置与维护 → 健康与设置（仅在 MindSpace 活跃时显示）；另提供「打开 CodeLeveler 设置」返回 Chat 设置页 |

- 非 MindSpace 后端（Legacy/Disabled/未初始化）时隐藏“健康与设置”，保留 Token 与成本、备份与切换，隐藏后端仍可通过 chart 查询状态与切换预检/启用/回滚。
- 模型/权限设置仍属于 CodeLeveler Chat 设置；MindSpace 提供显式“打开 CodeLeveler 设置”按钮触发 `openMainWindow({settings:true})`。
- 嵌入视图不显示旧页面头部/九个管理 Tab；仅展示维护分类导航与实际内容，不再把维护功能放回主编辑导航。

## 真实 Electron 验收

- `maintenance_entry_tabs`：三个分类按钮存在。
- `r51_usage_reachable`：Token 与成本页文本显示 Token/用量。
- `r51_backup_and_verify_reachable`：备份页包含“创建备份/记忆后端切换/回滚到 Legacy Memory”，点击真实“创建备份”出现“备份已创建”，并触发“校验”。
- `r51_health_settings_reachable`：健康与设置页出现健康/自动提交/布局文本。
- 截图 `v1-maintenance-light-1280.png`。

## 继承证据与限制

- R5.1 的完整真实桌面验收（Legacy→启用→审批→备份→恢复→usage→回滚→再启用）在 `docs/dev/mindspace-r5-1/` 记录；本轮未重复执行真实恢复应用/Cutover 写操作来避免改变隔离夹具并节省时间，仅验证新入口与真实备份创建/校验/状态投影。
- 旧 R5.1 桌面脚本针对旧内嵌页面 DOM，未作为回归脚本重跑；同一 `knowledge.mjs` 投影及其协议未修改，Rust Backup/Cutover 回归见 [regression.md](regression.md)。
