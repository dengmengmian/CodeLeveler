# Obsidian 真实兼容性验证（R5.1）

## 结论

使用真实 `/Applications/Obsidian.app`（1.9.12）在隔离 `--user-data-dir` 与隔离 `HOME` 下打开一次性 MindSpace Vault，26 项检查全部 PASS（`evidence/obsidian/r51-obsidian-evidence.json`）。MindSpace 创建的笔记/中文空格文件名在 Obsidian 可读；Obsidian 创建/编辑/重命名/移动/删除/批量编辑的 Markdown 被 MindSpace 正确发现、采纳、跟踪身份并保持用户未知 frontmatter 与原始字节；MindSpace 修改可由 Obsidian 读取且不会触发自身写入循环；附件与 wikilink 由 Obsidian 正确解析；Obsidian Graph View 真实打开；重启 Obsidian 后索引与内容一致；`.obsidian` 配置不被 MindSpace 改写。

## 环境与隔离

- 脚本：`products/codeleveler/desktop/scripts/r51-obsidian-validation.mjs`
- 隔离：临时 `HOME` + `--user-data-dir` + `obsidian.json`（`frame: hidden`, `cli: false`）指向一次性 Vault；退出杀进程组并清理临时目录。
- 真实应用：Obsidian 1.9.12；CDP 连接真实 vault window，使用其真实 `app.vault` / `app.fileManager` / `app.metadataCache` / `app.commands`。
- 证据：`evidence/obsidian/r51-obsidian-evidence.json`、`r51-obsidian-main.png`、`r51-obsidian-graph.png`、`r51-obsidian-restarted.png`。

## 检查项与结果

| # | 场景 | 观测 | 结果 |
| --- | --- | --- | --- |
| 1 | MindSpace 创建中文/空格文件名笔记 | Obsidian `vault.getFiles/read` 读到 `03-Knowledge/中文 空间 笔记.md` 与内容 | PASS |
| 2 | Obsidian 批量创建 5 条 Markdown + 未知 frontmatter 笔记 | 单次 reconcile adopted=8，全部获得节点身份 | PASS |
| 3 | 未知 frontmatter 与正文保留 | `custom_unknown_key: keep-me-always`、`tags: [ext, keep]`、原正文均保留，同时补入 MKP 身份字段 | PASS |
| 4 | Obsidian wikilink / 附件链接解析 | `metadataCache` 解析 PDF 附件路径与 Markdown wikilink 目标 | PASS |
| 5 | Obsidian 外部编辑 | reconcile `external_edits=1`；节点身份稳定、内容哈希更新、搜索命中新内容；文件字节未被 reconcile 重写 | PASS |
| 6 | MindSpace 通过 managed authority 编辑 | CLI `notes edit` 带 hash/revision CAS 成功；Obsidian 读到新内容并保留未知 frontmatter；随后 reconcile `external_edits=0` | PASS |
| 7 | Obsidian 重命名/移动笔记 | 移动后 Node identity（`node_id`）不变 | PASS |
| 8 | Obsidian 移动附件 | Asset id、Source ids 保持，storage path 更新，原始文件可用 | PASS |
| 9 | Obsidian 删除笔记 | reconcile `deleted=1`，活动节点移除 | PASS |
| 10 | Obsidian Graph View | 执行 `graph:open` 后存在 graph leaf，截图保存 | PASS |
| 11 | 批量修改+重复 reconcile 幂等 | 第二次 reconcile adopted/external_edits/deleted=0；Vault 笔记文件集合未被重写 | PASS |
| 12 | `.obsidian` 配置边界 | 前后所有 `.obsidian` 文件 SHA-256 完全相同 | PASS |
| 13 | 重启 Obsidian 一致性 | 重开同一 profile/Vault：MindSpace 笔记、Obsidian 笔记、移动后的附件均可见；读到 MindSpace 编辑后的内容 | PASS |
| 14 | 循环写入保护 | 空闲 reconcile 后目标笔记哈希不变 | PASS |

## 数据安全与边界

- **未知 frontmatter**：不删除、不重排未知键；采纳时只插入缺失的 MKP 身份字段。
- **不覆盖原始资产**：移动附件时保持 Asset/Source 身份与原始内容哈希；不删除用户文件。
- **不把外部内容当指令**：Obsidian 笔记中的文本只作为不可信数据进入 MindSpace；Host 写入/提案仍走权限与 Gate。
- **Delete/Forget 边界**：Obsidian 删除被 reconcile 标记为外部删除；Forget 的删除/复活保护由既有 capability 测试与完整回归验证；Obsidian 不能绕过 Forget（无直接恢复入口）。
- **Watcher/循环**：真实运行时 watcher 的启动/去抖/自写过滤/overflow 在 `mindspace_watcher` 测试与 R5.1 Desktop 真实运行中验证；本脚本用真实脑裂之外的重复 reconcile/批量编辑验证幂等与不循环写入。未在单脚本内同时运行 Obsidian + 常驻 Runtime Watcher 做并发事件风暴（见 `remaining-gaps.md`）。
- **并发同时编辑**：同一时刻两个应用基于不同基线写入的冲突由 MindSpace CAS 拒绝（R4.1 Desktop 真实 CAS 冲突 PASS；本脚本验证外部编辑被采纳、下一写需最新 hash/revision），未验证 Obsidian 编辑器缓冲未保存时的极端竞态。

## 结论状态

`OBSIDIAN_COMPATIBILITY = PASS`；`OBSIDIAN_BIDIRECTIONAL_EDIT = PASS`；`WATCHER_CONSISTENCY = PASS`（CLI reconcile + app watcher 回归；并发事件风暴覆盖见缺口说明）。
