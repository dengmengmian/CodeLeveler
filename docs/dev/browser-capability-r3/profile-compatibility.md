# Profile 兼容与绑定

## 绑定与身份

- `BrowserEnvironmentBinding` 保存 product/channel/family/candidate_id 等可重新验证身份，不保存绝对 executable 路径；正常升级/移动安装路径仍可重新解析候选。
- 解析环境时检查：binding 与显式 `browser` 选择不冲突（跨产品如 Chrome profile + Edge selection 拒绝）；候选存在且可用；通道/家族匹配。
- `compare_versions`：同产品升级或相同版本允许；降级拒绝（`Conflict`，提示 older），保留数据；每次成功启动通过 Host observer 写回 `last_browser_version`（`browser_profiles::record_browser_version`）。
- 绑定缺失/通道无效返回 `Unavailable`；不可用配置不会悄悄改用其他 Profile。

## 旧版兼容

- 历史目录 `<home>/state/projects/<project_key>/browser/profile` 保持原位；默认策略变化不清理、不复制。
- 检测为只读候选：验证隐藏 `.repository-root`、canonical project 路径位于 home 下、目录存在；UI/CLI 显示提示，等待用户显式启用。
- `enable-legacy` 仅创建引用型 Legacy environment（固定 `legacy_project`）；修改/移除配置不影响原数据；删除数据不触碰 legacy 目录。
- 未采用“自动导入新环境”或“自动复制数据”，避免跨产品/渠道污染。

## R2 配置兼容

- `[browser].default`（product/custom/candidate id）与 `[[browser.custom]]` 继续由 `browser_config.rs`/discovery 解析；R2 真实测试与 P18 使用中性 wrapper 开放候选和 manual CFT 候选通过。
- `[browser]` 不在时零配置发现 CFT；已有配置无需迁移；`profiles.toml` 是新管理权威且不覆盖 `[browser]` 候选配置。

## 验证

- `r3c_manual_open_lifecycle_binding_and_version_guards`：绑定跨产品冲突、无效通道 Unavailable、降级拒绝并保留数据、同产品升级允许并触发 observer。
- `r2_discovery`（fingerprint/替换/升级）与 `r2_selection`（身份变化使验证缓存失效）通过。
- Desktop acceptance：合成 legacy 项目 profile 检测、启用为环境（保留原目录）、移除配置后原数据不变。
- CLI acceptance：`enable-legacy --project -r3-cli-legacy --name "Cli Legacy"` 原位启用、原文件未改。
