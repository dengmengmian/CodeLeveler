# Obsidian Compatibility

## 结论

本轮同时保留并验证两层兼容：

1. **文件级兼容**：`leveler-mindspace --test obsidian_compat` PASS（1 test），包括 Obsidian 风格 YAML/Wikilink 文件、Runtime reconcile 与身份保持；真实 Electron 中另有零缩进 serde YAML 与 CRLF 的无损读写测试。
2. **真实 GUI 兼容**：使用隔离 profile 的 `/Applications/Obsidian.app` **1.9.12** 完成真实双向读写；未触碰用户已有 Obsidian 进程/配置，也未把文件级测试冒充 GUI。

因此 `OBSIDIAN_FILE_COMPATIBILITY = PASS`、`OBSIDIAN_GUI = PASS`（限定 macOS Obsidian 1.9.12 隔离环境）。

## 真实 GUI 证据（`evidence/obsidian-gui/`）

- 隔离：独立 `--user-data-dir=/private/tmp/obs_v12/profile`、独立 vault `/private/tmp/obs_v12/vault`、临时 HOME；已有用户 Obsidian 进程（PID 80046）未停止/未修改；测试后隔离进程退出。
- `summary.json` + 4 张截图：

| 检查 | 结果 |
| --- | --- |
| Properties 投影 | Obsidian Properties 显示 `author=张三`、`tags=[obsidian]`、`mkp_version=1`（测试.md） |
| Reading view Wikilink | 渲染内部链接 `另一篇`；点击打开另一篇并显示返回 `测试` 的链接 |
| Live Preview 编辑 | 真实 GUI 编辑正文并保存 `OBSIDIAN_GUI_EDIT`；文件保留 frontmatter 与结构 |
| Properties 编辑 | 在 Obsidian Properties 修改 `author` 为 `李四`；tags、mkp_version 与正文保留，文件保存为 `author: 李四` |
| Runtime → Obsidian | Runtime 初始化隔离 state 并创建 `03-Knowledge/兼容笔记.md`（`nd_01maknc5470j4rv3b4afpvd2c8`）；Obsidian 显示全部 MKP Properties；编辑正文加入 `OBSIDIAN_ROUNDTRIP_V12` 保存 |
| Obsidian → Runtime | 重新 reconcile：`external_edits=1, identity_conflicts=0, parse_errors=0, index_synced=true`；同一 node_id 与路径保持 |

截图：`shot-reading2.png`、`shot-link2.png`、`prop-edited-ok.png`、`runtime-note-edited.png`。

## 产品侧兼容设计

- 原始 Markdown 为真源；frontmatter 保持原有字段顺序、注释、引号、未知键、CRLF；YAML 只解析校验不重写。
- 托管 `mkp_*` 字段在 Properties 只读，但在源码模式完整可见；Obsidian 可读/写自定义字段并由 Runtime reconcile 收敛。
- Wikilink/相对链接与 Obsidian 阅读视图互操作；移动操作迁移产品支持范围内的链接。
- 外部修改由 reconcile 识别为 external edit，不破坏 Node ID；文件级测试与 GUI 往返均无 identity conflict。

## 未验证 / 限制

- 未测试 Windows/Linux Obsidian、Obsidian Mobile、旧版 Obsidian。
- 未穷举插件私有语法、Dataview/Canvas 等扩展文件；它们按普通 Markdown/frontmatter 处理。
- GUI 测试使用隔离 profile 的自动化驱动（CDP/Playwright），未做完整人工长期编辑体验。
