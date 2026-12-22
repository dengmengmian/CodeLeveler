# Watcher & Obsidian Validation

## 1. Watcher 实现（`leveler-app/src/mindspace/watcher.rs`）

- 依赖 `notify`（OS 文件系统事件；macOS 默认 FSEvents，Linux/Windows 对应 notify 后端），
  递归监听 canonical Vault 根。
- 生命周期：`MindSpaceRuntime::recover` 启动（幂等）+ `Application::start_mindspace_watcher`；
  `cancel_workers`/`stop_mindspace_watcher` 取消并等待；不创建第二套 commit authority，
  最终只调用既有 `MindSpaceService::reconcile`（scope lease/busy 重试）。
- 启动时先挂监听再执行一次有界全量 reconcile（重启/差异对账），之后：
  - **去抖**：200ms 尾沿，连续事件重置截止，上限 2s 防止持续写入饥饿；一批事件合并一次 reconcile。
  - **有界批处理**：pending 路径上限 256；`.obsidian/.git/.trash/.mindspace` 等点路径忽略；
    非 `.md` 且非目录的瞬时写入/临时文件事件忽略；超过上限或 `need_rescan()` / notify
    错误/事件通道关闭标记 `full_scan` 并清空路径（溢出/丢事件恢复）。
  - **自写事件去重**：所有 pending 路径若在权威 state 中已有节点且 Vault 实际 hash 等于
    node.content_hash，则视为自身提交/采纳写入，计入 `self_writes_ignored` 不触发 reconcile；
    任一不匹配（新/改/删/移/目录）才 reconcile。Commit Authority 的自写与状态一致，不产生循环修订。
  - **Busy 协调**：reconcile 遇 scope lease busy 时每 100ms 重试（最多 50 次），不误报成功/失败。
  - **诊断**：`Application::mindspace_watcher_json()` 返回 running/started_at/reconciles/
    full_scans/overflow_full_scans/self_writes_ignored/last_reconcile_at/last_external_edits/
    last_adopted/last_moves/last_renames/last_reconcile_ms/last_error（无内容/秘密）。
- 局限：去抖批次后调用既有有界全量 reconcile（扫描受 `max_scan_files`/`max_scan_entries`/
  `max_markdown_bytes` 约束），不是只扫描脏路径的增量算法；大 Vault 高频编辑成本未压测。

## 2. Watcher 验证

| 行为 | 测试/证据 |
| --- | --- |
| 初始全量/重启对账 | `mindspace_watcher::...` 启动后 `full_scans>=1`；停止 watcher 期间修改文件，重启后 full_scan 增加且 state hash 追上 |
| 新建/外部编辑 | 外部创建 `03-Knowledge/external-watch.md` -> reconcile adopt + revision；外部修改 -> revision |
| 去抖合并 | 连续 5 次快速外部写 -> 仅 1 次额外 reconcile，最终内容收敛 |
| 自写过滤 | 经 proposal approve + `commit_proposal` 写入 `00-Inbox/self-write.md` -> `self_writes_ignored>=1`，短暂窗口内 reconciles 不增加，node revision 不循环 |
| 无重复身份 | reconcile 循环后 `identity_conflicts` 为空 |
| 溢出/Rescan/错误事件 | 单测 `pending_batch_bounds_paths_and_marks_overflow`（>256 路径 -> full_scan+overflow 清空）、`pending_batch_skips_dot_directories...`、路径归一化单测 |
| 队列/幂等 | 复用 R1 reconcile/scope lease；无新状态表 |

## 3. Obsidian 兼容验证

确定性测试 `capabilities/leveler-mindspace/tests/obsidian_compat.rs`（真实文件系统、
独立临时 Vault）：
- 英文系统目录 + 中文文件名 `00-Inbox/中文笔记.md` + 英文 `03-Knowledge/english-note.md`；
- `.obsidian/app.json` 存在但被扫描忽略、不被改写、不要求创建；
- 外部修改 YAML frontmatter（新增/保留 `aliases`、`custom_field`）被 reconcile 采纳为新
  Revision，Node ID 不变、未知字段字节保留；
- 同目录 rename、跨目录 move：Node ID/Revision/Wikilink 目标稳定，无新节点；路径历史记录；
- 裸 Wikilink `[[中文笔记]]` 重命名/移动后仍解析到同一 node id；
- Proposal 已批准后外部 Obsidian 保存 -> `CommitOutcome::Conflicted`，人工字节不被覆盖，
  proposal 标 `conflicted`。
- 与 R1 `vault_consistency`（12 项）、`layout_compatibility`（5 项）共同覆盖 Obsidian
  兼容 Markdown/YAML/CRLF/Unicode/大小写/特殊字符/移动/冲突。

## 4. 真实 Obsidian GUI

**NOT_TESTED**：本机存在 `/Applications/Obsidian.app`，但未在隔离配置下启动真实 GUI
（避免读写用户真实 Obsidian 配置/Vault），也未进行 GUI 自动截图/交互验收。不宣称完整
Obsidian GUI 产品兼容；上述结果仅证明文件/索引/链接/冲突层的 Obsidian 兼容行为。
