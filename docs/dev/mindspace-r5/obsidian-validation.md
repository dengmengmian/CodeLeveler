# Obsidian Compatibility

## 状态：NOT_TESTED（真实 Obsidian GUI 本轮未复跑）

- 本机存在 `/Applications/Obsidian.app`，但既有真实 Obsidian Playwright 脚本 `docs/dev/mindspace-r4/obsidian-r4-validation.mjs` 依赖 `products/codeleveler/desktop/node_modules/playwright`；R5 worktree 和本地 main 当前都没有该 `node_modules`，R5 不擅自安装依赖，因此未执行真实 Obsidian GUI 测试。
- 代码/兼容性层证据（非 GUI）：
  - 既有 `capabilities/leveler-mindspace/tests/obsidian_compat.rs`（Obsidian 兼容 frontmatter/Wikilink/Markdown）与 `layout_compatibility.rs`、`vault_consistency.rs`（外部编辑/重命名/移动/同名/特性 frontmatter 保留）在本轮 `leveler-mindspace` 全量测试中 PASS。
  - 备份/恢复保持 Vault Markdown 原样字节与相对路径，恢复后可被 Obsidian 直接作为普通 Vault 打开（由兼容性测试与字节保留验证支撑，不等同真实 GUI 操作）。
- 未验证项：真实 Obsidian 打开/编辑/Wikilink 解析/附件链接/文件移动后 reconcile/备份恢复后重新打开。
