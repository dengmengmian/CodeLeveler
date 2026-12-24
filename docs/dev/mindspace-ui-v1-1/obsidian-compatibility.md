# Obsidian 兼容与外部编辑

## 已执行的真实文件级验证（真实 Electron + 真实 Runtime）

MindSpace 与 Obsidian 共用同一 Vault 的 Markdown + YAML Frontmatter 文件。本轮隔离 Vault 中模拟 Obsidian 外部修改并验证完整链路：

1. MindSpace 打开富 Frontmatter 笔记，在折叠视图编辑正文并保存 → 文件 Frontmatter 原字节完全保留（注释、字段顺序、引号、数组、多行标量、非 ASCII、未知字段）。
2. 外部进程改写文件 Frontmatter（将 `author` 改为 `李四` 并加入 `obsidian_field: true`，保留正文与原有结构）→ Runtime watcher 自动 reconcile；重新打开 MindSpace 编辑视图显示新属性摘要（`李四`、`obsidian_field`）。
3. MindSpace 再编辑正文并保存 → 文件同时保留外部 Frontmatter 修改与新正文（`MINDSPACE_AFTER_OBSIDIAN_EDIT`），YAML 仍合法。
4. MindSpace 持有未保存正文草稿时，外部再次改写 Frontmatter（`author` 改为 `王五`）→ MindSpace 保存触发 CAS 冲突：`未覆盖任何一方内容`；Vault 保持外部版本（含 `王五`，不含本地草稿）；冲突面板保留「我的本地草稿」供比较；重新加载服务器版本后回到干净阅读视图。
5. 源码模式手改 Frontmatter 属性行（追加合法行内注释）保存成功；其余所有字节与正文保持不变。

相关检查 ID 见 `real-electron-acceptance.md` 与 `evidence/real-electron/acceptance.json`。

## 最终 main 复验

同上文件级 Obsidian 兼容检查已在最终 main 干净源码（`c50c754c`，`evidence/final-main/real-electron/acceptance.json`）再次 PASS。

## 真实 Obsidian.app GUI

**`FRONTMATTER_OBSIDIAN = NOT_TESTED`**（真实 Obsidian.app GUI 未在本轮启动）。上述验证是**文件级** Obsidian 兼容场景（真实 Vault 文件外部写 + Runtime watcher/reconcile + CAS），不冒充真实 Obsidian 客户端 GUI 验收；历史 R5 Final 的 Obsidian 验证证据未被本轮重跑覆盖。
