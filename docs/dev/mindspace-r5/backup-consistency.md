# Backup Consistency Model

- **单一生效边界**：备份创建在 Space commit scope lease 保护下执行；Commit/Import/Forget/Reconcile/Dream 等写路径获取同一 lease，无法越过备份快照边界。active lease 时 `create_backup` 明确 `Busy` 失败，不生成半个备份。
- **SQLite**：所有检测到的 SQLite 文件使用 Online Backup API 生成独立快照并 `PRAGMA integrity_check`，目标为 rollback-journal 模式；不直接复制 WAL 数据库主文件。恢复后清除快照内 scope locks，避免把备份创建的临时租约变成目标环境幽灵任务。
- **Vault ↔ State**：快照期间 Vault 文件与 state.sqlite 均处于同一 lease 窗口；外部文件系统改动不受 lease 约束，恢复后以 state 为权威，通过 `reconcile` 对齐文件（新增/修改/删除/move/rename）并重建派生 index。派生 index 不进入备份，避免把非权威缓存当作真相源。
- **外部引用**：external asset 原文件不复制；manifest 记录 `asset_id/content_hash/availability`，state 保留原始路径引用，恢复后的可用性由宿主检查（missing/available/unknown 显式）。
- **可验证性**：manifest 记录每文件 size+BLAKE3 与整体 checksum；verify 同时校验 SQLite integrity/schema/space 与未声明 payload 文件。篡改/缺失/版本不兼容均 fail closed。
- **恢复原子性**：staging 复制→逐文件校验→state 校验→旧目标 displaced rename→staging 换入→post 校验；失败回滚 displaced。旧数据保留在 `.r5-pre-restore-*`，不静默覆盖。
