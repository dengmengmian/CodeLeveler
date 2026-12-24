# Frontmatter Correctness

## 根因

正式 Runtime 的 serde_yaml 输出像下面这样的零缩进序列：

```yaml
mkp_relations:
- id: rel_0123456789abcdefghjkmnpqrs
  type: supports
  target: nd_0123456789abcdefghjkmnpqrt
  status: active
  sources:
  - src_0123456789abcdefghjkmnpqrs
```

旧前端解析器按“缩进更深的行属于上一字段”的简单层级推导；列 0 的 `- id:` 被当成新顶层字段/非法行，`mkp_relations` 解析失效，导致 notes 落入源码回退、阅读泄漏 YAML fence、外部标题与编辑器 H1 重复。单纯修 fixture 特例不能解决嵌套来源与其它 serde 输出。

## 修复

- **单一事实源**：原始 Markdown 文本始终是编辑真源；`yaml` 2.8.2 只做语法校验/值投影，不用于重写整个 frontmatter。
- **原始偏移投影**：`products/codeleveler/desktop/src/mindspace/frontmatter.mjs` 扫描顶层字段与序列/嵌套块，记录每个字段在原文中的精确起止偏移、kind 与可编辑性。
- **零缩进序列**：顶层 mapping 的下一列 0 序列项（含嵌套 `sources:` 列缩进 `-`）正确归属上一键；YAML 解析用于确认语义。
- **托管/自定义**：`mkp_*` 为托管字段只读展示；自定义单行 scalar 与 flow array 可编辑；多行/嵌套进入源码编辑入口。托管字段与未知字段保持原顺序、注释、引号与未知键。
- **单行无损替换**：`updateFrontmatterField` 只替换目标 key 的原始值跨度；CRLF 使用原换行符；未触碰字节不变。
- **标题同步**：`updateTitle` 在同一文档更新首个 H1 与托管 `mkp_title`（单行属性），不重写 YAML；特殊字符转义；无 H1 时按约定插入。
- **非法 YAML fail-closed**：校验失败给出稳定错误码（`unclosed_quote`、`unclosed_flow`/`bracket_mismatch`、`tab_indent`、`duplicate_key`、`invalid_line` 等），编辑进入完整源码与警告，阅读显示只读原文与警告，原字节不改。

## 字节级证据

`evidence/frontmatter/byte-checks.json` 由干净 main 上的实际生产模块生成：

| 场景 | 结论 |
| --- | --- |
| serde 零缩进 `mkp_relations` | `valid=true`，`relations_kind=sequence`，`relations_editable=false`，原文重组逐字节一致 |
| 自定义 `author` 单行编辑 | 仅第 16 行变化 `"张三"` → `"李四"`；前后 SHA-256 `6bceea2f…` → `54f4ebdf…`；relations 块与正文保留 |
| 标题编辑 | `mkp_title: "关系笔记改名"` 与 `# 关系笔记改名` 同步；自定义字段/relations/注释保留；SHA `d2a65136…` |
| CRLF 标题编辑 | 23 个 CRLF 保持 23 个，lone LF=0；标题两处更新 |
| 无效 YAML | `valid=false`, `error=unclosed_quote`；原文重组逐字节一致，SHA `6bc1fb8f…` |
| 阅读投影 | 正文不含 `mkp_relations:`，标题取 `关系笔记` |

真实 Electron 验收：
- `default_direct_edit_hides_serde_yaml_frontmatter_and_duplicate_h1`：默认编辑隐藏 YAML/H1，`fmState=valid`，Editor 内 H1 行数 0。
- `properties_projection_managed_readonly_and_lossless_custom_fields`：托管字段无 input/源码按钮，自定义可编辑（flow array/长文本等）。
- `property_edit_replaces_only_target_line_with_crlf_and_order_preserved`。
- `inline_title_syncs_h1_and_mkp_title_in_one_document_update`。
- `fold_selection_guard_keeps_frontmatter_and_crlf_bytes_exact`：折叠与保护后 CRLF 尾部逐字节一致。
- `invalid_yaml_switches_to_full_source_warning_and_keeps_bytes`。
- `invalid_yaml_reading_shows_warning_and_raw_readonly_without_rendering_yaml`。

单元测试：`test/frontmatter.test.mjs` 10/10 PASS，含无 frontmatter、空 frontmatter、用户自定义 frontmatter、serde nested、CRLF、流式数组、非法引号等。Desktop 总 462 PASS。
