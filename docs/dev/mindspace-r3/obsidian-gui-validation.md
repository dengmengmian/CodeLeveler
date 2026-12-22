# Real Isolated Obsidian GUI Validation

## 1. 隔离方式

- 使用真实安装的 `/Applications/Obsidian.app`，但启动时指定独立临时 `HOME`、独立 `--user-data-dir`，并只在其中写入 `obsidian.json` 指向临时 MindSpace Vault。
- 用户正在运行的 Obsidian（原 PID，真实 `~/Library/Application Support/obsidian` 与 iCloud vault）全程未被指向、未被修改；验证结束只终止临时进程组并清理临时目录。
- 通过 `--remote-debugging-port=0` + `DevToolsActivePort` 连接到隔离 Obsidian 的 CDP；核对 `app.vault.adapter.basePath` 等于临时 Vault 后才执行操作。
- 脚本：`docs/dev/mindspace-r3/obsidian-validation.mjs`；证据：`evidence/obsidian/obsidian-evidence.json`、`evidence/obsidian-run.log`、截图 `obsidian-opened.png` / `obsidian-edited.png`。

## 2. 实际验证结果（PASS）

| 项目 | 观测结果 |
| --- | --- |
| Obsidian 打开真实 MindSpace Vault | `vault_opened_by_obsidian = true`；隔离 Vault 下生成 `.obsidian` 配置；无用户数据访问 |
| 建笔记 | 经 Obsidian 自身 `app.vault.create` 创建 `00-Inbox/obsidian-gui-note.md` |
| 编辑保存 | 打开文件到真实编辑器，使用 PTY/CDP 键盘在 `.cm-content` 输入文本；等待自动保存后磁盘文件包含 `OBSIDIAN_TWO`（`create_edit_save.contains_typed=true`） |
| Markdown / frontmatter | 创建带 `obsidian_prop: value` 与 `[[obsidian-target]]` 的源笔记；Obsidian metadata cache 读取 frontmatter 值 `value`，链接解析到 `00-Inbox/obsidian-target.md` |
| Wikilink | 上述链接经 Obsidian `getFirstLinkpathDest` 验证为真实解析；MindSpace reconcile/index 同样能索引该 Wikilink |
| 重命名 / 移动 | 通过 Obsidian `app.fileManager.renameFile` 将目标移到 `01-Projects/obsidian-target.md`；文件移动成功，源笔记链接解析自动跟随到新路径 |
| 外部编辑与文件监控 | 外部写入 `00-Inbox/obsidian-external.md` 为 `EXTERNAL_CHANGE`；Obsidian 文件监控/缓存读取并观察到最新内容（`external_edit_observed=true`） |
| MindSpace 互操作 | 真实 `leveler mindspace reconcile --json` 扫描 5 个文件全部 adopted，index_synced=true、无 parse error；`mindspace nodes list --json` 返回由 Obsidian 创建/移动/编辑的节点（含 `obsidian-gui-note.md`、`obsidian-target.md` 路径） |
| 退出清理 | 仅终止临时启动的 Obsidian 进程组，临时目录删除；用户原 Obsidian 进程保持运行 |

## 3. 限制与披露

- 验收平台为 macOS；Windows/Linux Obsidian 未实测。
- “新建/重命名/移动”调用的是 Obsidian 应用自身的 Vault/FileManager API（在真实隔离 Obsidian 渲染进程内执行），编辑保存使用真实编辑器键盘输入；未逐项手工点击全部菜单。
- 首次测试启动因 Obsidian 更新检查（网络代理失败需约 40s）导致 Playwright 连接超时；后续改用 CDP 连接与较长等待后成功。该失败属于测试启动/等待策略，不是 MindSpace Vault 兼容性失败；历史记录未删除。
- 未测试 Obsidian 社区插件、同步服务或用户在 Obsidian 中同时编辑并制造其内部冲突对话框的完整人工路径；已验证外部变更被文件监控观察及 MindSpace 保存冲突不覆盖。
