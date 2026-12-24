# File Identity and Links

## 结论

R3 的移动/重命名不改变笔记的稳定 Node ID；Revision 以原子写入和既有 Authority 记录；Source/Relation 引用随 Node 身份保持；Wikilink 在文件夹/笔记移动后由 Rust Authority 迁移，覆盖根限定与相对路径并处理移动导致的相对深度变化。真实 Electron 与 Rust 测试均验证移动后旧链接指向新位置、打开节点仍解析同一笔记。

## 实现机制

- **身份**：`files.rs` 移动/重命名在路径层执行，不重写 `mkp_node`；返回的 action 和随后 reconcile 保持同一 `node_id`；Source 关联使用 Node ID，关系边也基于 Node ID，不因路径变化断开。Obsidian GUI 编辑往返中验证 `nd_01maknc5470j4rv3b4afpvd2c8` 保持不变。
- **标题**：笔记重命名同步首个 H1 与托管 `mkp_title`（通过既有 CAS 基线）；文件夹重命名不改文件名/笔记标题。
- **链接迁移**：`rewrite_link_target` / `rewrite_links_in_text` 扫描 Markdown Wikilink（保留 alias 与锚点），区分根限定 `/dir/note`、Space 相对路径与文档相对路径；移动后计算原目标相对新源文件的深度并写入正确目标；仅匹配真实被移动目标，不误改无关文本。
- **原子与回滚**：移动/重命名先完成路径操作或内容写入，后迁移引用；若链接重写/写回失败则回滚已移动文件/目录并返回错误；避免“移动成功但引用半更新”。
- **目录递归**：文件夹移动遍历子树笔记、按新旧深度更新链接；受管资源目录拒绝移动；最后 `service.reconcile()` 收敛并写审计记录。
- **CAS**：重命名笔记更新内容时基于读取到的基线与 Authority 写入；外部同时更改会按冲突协议失败，不覆盖。

## 证据

### 真实 Electron（`evidence/main-validation/real-electron/acceptance.json`）

| Check | 观察 |
| --- | --- |
| `folder_rename_moves_subtree_updates_open_note_and_migrates_qualified_links` | Alpha → Gamma 后打开笔记路径更新；链接变为 `[[03-Knowledge/Gamma/Beta/阿尔法笔记|阿尔法]]` |
| `move_note_via_target_directory_tree` | 移动到 `01-Projects/阿尔法笔记.md` |
| `rename_note_updates_path_h1_and_mkp_title_at_expected_base` | `00-Inbox/文件操作笔记改名.md`，H1 与 `mkp_title` 同步并保持原 frontmatter 元数据 |
| `restore_last_deleted_returns_note_to_original_path` / `restore_last_deleted_restores_folder` | 恢复回原路径与结构 |
| `runtime_reconcile_clean_and_notes_preserved` | 测试结束 reconcile：identity_conflicts=0；除预置非法 YAML 样本外无 parse error；9 笔记保留 |
| `graph10k_nodes_match_vault_and_edges_are_typed` | 10k 抽检 240 节点路径全部存在，边均为类型化 relation 边，无 dangling |

### Rust

- `files_ops`：`file_operations_preserve_identity_links_and_cas`（3 测试组之一）：重命名/移动保持 node_id、更新链接、CAS 基线拒绝过期写入。
- `files_ops`：`moving_folder_rewrites_relative_link_depth`：子树移动后相对链接深度更新。
- `obsidian_compat`：Obsidian 风格 frontmatter/Wikilink 文件经 Runtime reconcile 保持身份。
- 真实 Obsidian GUI 中 Runtime 创建的 `03-Knowledge/兼容笔记.md` 被 Obsidian 编辑保存后重新 reconcile：`external_edits=1, identity_conflicts=0, parse_errors=0, index_synced=true`，node_id 不变。

## 限制

- 链接迁移覆盖本轮支持的标准 Markdown Wikilink 目标与相对链接；不承诺改写任意插件专属 URL、嵌入语法扩展或未解析的纯文本路径。
- 受管 Asset 身份随资产表保持，但本轮未提供资产移动/重命名 UI/协议，因此不含其链接迁移承诺。
