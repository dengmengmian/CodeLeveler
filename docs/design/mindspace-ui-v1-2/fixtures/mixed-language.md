---
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_mixed
mkp_type: note
mkp_title: "Mixed-language typesetting · 中英混排"
mkp_status: active
mkp_created: 2026-12-19T10:00:00Z
mkp_updated: 2026-12-23T16:20:00Z
author: "maf"
tags: [typography, i18n, Markdown]
summary: |
  中英混排、长链接和行内代码的排版样例。
---
# Mixed-language typesetting · 中英混排

在中文正文里嵌入 English terms、数字 2026 与代码 `mindspace.renderMarkdown()` 时，字距、行高和标点停顿都应保持自然。不要用全角空格硬凑间距，也不要让 `inline-code-with-a-very-long-identifier-that-keeps-going` 撑破列宽。

## 段落与引用

> A good editor gets out of the way. 好的编辑器不会要求用户在“阅读模式”和“编辑模式”之间反复保存、退出、再进入，而是让同一份 Markdown 原文自然流动。

- **Term** — 术语解释放在列表里，英文加粗与中文说明保持同一基线。
- **Long URL** — https://example.com/docs/knowledge-workspace/reference/markdown-rendering-and-editing-contracts?with=query&and=more
- **行内代码** — `leveler mindspace notes show 03-Knowledge/complex-markdown.md --json`
- **混合强调** — 这是 **加粗 English**、*斜体中文* 与 ~~已废弃的旧接口~~ 的组合。

## 中英混排表格

| 英文术语 | 中文含义 | 说明 |
| --- | --- | --- |
| Live Preview | 实时预览 | 非活动行接近排版效果，活动行保留 Markdown 原文 |
| Lossless Frontmatter | 无损 Frontmatter | 未修改的 YAML 字节原样保留 |
| CAS | 比较并交换 | 冲突时保留草稿，不静默覆盖 |

关联 [[复杂 Markdown 与知识工作流]] 与 [[Properties 与无损 Frontmatter]]。

