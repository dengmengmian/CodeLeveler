# R5 一致性备份与恢复契约

## 1. 备份布局与真相源

- 生成目录：`<state>/backups/<backup_id>/`（`backup_id = bk_<unix_secs>_<12hex>`）。目录与内容仅本地创建：`payload/` 文件落盘为 owner-only 0600（恢复时），不自动上传云端。
- 内容：
  - `payload/vault/**`：Vault 内常规文件（Markdown、受管原件 Assets 等），跳过点目录（`.obsidian`/`.git`/`.trash`/`.mindspace` 等）和配置 ignore 目录；符号链接不跟随并记入 `excluded`。
  - `payload/state/**`：state 目录全部持久文件（`state.sqlite`、`revisions/`、`conflicts/`、`capture/` 等）；排除 `backups/` 自身、派生 `index.sqlite*`（恢复后由 `reconcile`/`rebuild-index` 重建）与 SQLite `-wal/-shm/-journal` 旁路文件。
  - SQLite 文件使用 SQLite Online Backup API（`rusqlite::backup`）生成独立快照，强制 `journal_mode=DELETE` 并做 `PRAGMA integrity_check=ok`；不会在写入中直接拷贝数据库主文件。
  - `manifest.json`：`format=mindspace-backup`, `format_version=1`, `backup_id`, `space_id`, `created_at`, `code_version`, `state_schema_version=1`, `snapshot{lease_generation,captured_at_unix,capture_scope,vault_layout}`, 文件列表（area/path/size/content_hash/capture）、`excluded`、`external_references{asset_id,content_hash,availability}`、`state_summary`（节点/关系/revision/source/observation/proposal/tombstone/suppression/intent/issue/asset/chunk/import/visual 计数）与 `manifest_checksum`（去校验字段后的 BLAKE3）。
  - 外部引用资料（`storage_kind=external`）不复制原文件，只记录资产身份与抓取时可用性（`available_not_copied`/`missing_not_copied`/`unknown_not_copied`）；恢复后仍指向原路径并由宿主状态维持可用性判定。
- 一致性边界：备份全程持有 Space commit scope lease；正在 Commit/Import/Forget/Reconcile 的并发操作会以 `Busy` 阻塞备份而不是跨越快照边界。外部文件系统编辑/崩溃遗留不属于托管写入；恢复后统一由 `reconcile` 重新对齐 Vault/state/index（orphan capture/revision 由既有恢复逻辑处理）。
- 隐私：manifest 只含路径、大小、哈希与计数，不包含文件正文；备份验证/恢复日志不输出正文。

## 2. 校验（verify）

- 必须同时通过：manifest 解析、格式版本 `1`、state schema `1`、manifest checksum、`backup_id` 目录一致、`file_count` 一致、逐文件 size+BLAKE3 校验、无未声明 payload 文件、无符号链接、`state.sqlite` `integrity_check=ok`、meta `schema_version=1`、目标 `space_id` 存在。
- 任一失败返回 `valid=false` 与错误列表；CLI `backup verify` 以非 0 退出码报告。篡改 payload 或 manifest 均能检出（见 `r5_backup` 测试）。

## 3. 恢复（preflight → apply）

- CLI `mindspace backup restore <id>` 默认仅 **preflight（dry-run）**；必须显式 `--apply` 才写入。`--replace` 与 `--allow-forget-revival` 为独立显式授权。
- preflight 阻断条件：备份校验失败/版本不兼容、目标已有数据但未 `--replace`、目标 state 含**不同 Space ID**、目标路径非目录、磁盘空间不足（`statvfs` 可用字节 < manifest 总字节）、目标存在会被恢复复活的 Forget tombstone 且未显式 `--allow-forget-revival`。
- preflight 提示：离线/空目标 `post_backup_forget_unknown=true`——无法知道备份之后发生的删除，恢复结果只代表备份时间边界；不虚称可识别。
- apply 事务化保护：
  1. 完整 payload 复制到与目标同父目录的 staging（`.r5-restore-*`），逐文件再校验 hash/size；
  2. 校验暂存 `state.sqlite` 完整性、schema 与 Space；state 文件设为 0600、顶层目录 0700；
  3. 现有目标 Vault/state 被 rename 为 `.r5-pre-restore-*` **保留**（不删除），再交换 staging 到目标；任一步失败回滚已改名目录；
  4. 交换后清除备份快照携带的 scope lease 行（快照由备份租约持有，恢复后不能留下幽灵 in-flight 锁），并将 Space 记录的 `vault_path` 重绑到恢复目标 canonical 路径（新 HOME/新路径可用），写入审计；
  5. 复核恢复后 `state.sqlite` 完整性与 Space 存在；失败回滚到 displaced 原状；
  6. 返回 displaced 路径，提示派生 index 未恢复需 `reconcile`/`rebuild-index`。
- 默认同 state 目录恢复时，若 `backups/` 随旧 state 被移走，自动迁回新 state 的 `backups/`，避免恢复后备份库消失。

## 4. Forget 保护

- 目标 state 中存在 tombstone 时，以 tombstone 的 `target_id`、`target_path`、`content_hash` 对比备份 Vault 文件 hash 与备份 `state.sqlite` 的 nodes 行；任一命中即判定 `forget_revival_risks`。
- 默认阻断恢复（不改变目标）；只有在用户显式 `--allow-forget-revival` 时才执行，并在结果 `forget_revival_overridden=true` 与警告中披露。恢复本身不合并两份 state，也不删除 displaced 数据。
