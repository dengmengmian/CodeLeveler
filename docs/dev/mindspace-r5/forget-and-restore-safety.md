# Forget 与恢复安全

## 语义

- Forget 先写 tombstone + suppressed fingerprints（content_hash / normalized_text / node_id / path），再删除文件/revision/blob/index 行；索引重建/`reconcile` 不可复活（既有 `forget_safety`、`r4_assets::forget_asset_is_tombstone_first_removes_index_and_refuses_reimport` 通过）。
- 备份保留快照时点的内容；恢复较旧备份可能重新引入在备份之后被 Forget 的内容。`restore_preflight` 以目标 state 当前 tombstone 对比备份 Vault 路径/哈希及备份 state node 身份/路径/哈希，命中即列入 `forget_revival_risks` 并默认阻断。
- 仅显式 `--allow-forget-revival` 可覆盖，结果 `forget_revival_overridden=true` 并带 warning；禁止静默覆盖。
- 对空/离线新环境，目标没有 tombstone 记录，恢复无法知道备份之后发生的删除：预检返回 `post_backup_forget_unknown=true` 并警告时间边界，不虚称可识别。

## 验证

| 测试 | 结果 |
| --- | --- |
| `r5_backup::restore_blocks_or_explicitly_overrides_forget_revival`（默认阻断、目标状态不变；显式覆盖恢复并报告） | PASS |
| `leveler-cli/tests/mindspace_r5_commands.rs::restore_cli_blocks_forget_revival_until_explicitly_allowed` | PASS |
| `r5_quality::forget_is_space_scoped_and_never_resurrects_in_shared_state`（共享 state 双 Space，forget A 不影响 B；A reconcile/rebuild 不复活；A 同路径/内容保留 suppressed；B 独立命名空间可采纳） | PASS |
| 既有 `forget_safety` / `r4_assets` cover 2-revision purge/blob/refcount/source/asset forget | PASS（见全 crate 测试日志） |

## 残余边界

- 备份不加密（未自研密码学）；本地文件由 OS 权限与 0600/0700 保护，备份库不自动上传。真实多用户/云端加密属后续范围。
- 不合并两份 state：显式覆盖恢复会以备份快照替换目标 state（旧 state displaced 保留），不会把目标新知识合并进恢复结果。
