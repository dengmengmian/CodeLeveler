---
# 这是顶层注释：源码模式可见；默认属性面板不展示注释内容，但保存时保留。
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_frontmatter
mkp_type: note
mkp_title: "Properties 与无损 Frontmatter"
mkp_status: active
mkp_created: 2026-12-20T08:15:00Z
mkp_updated: 2026-12-24T11:42:00Z
author: '麻凡'
tags: [frontmatter, yaml, 兼容性]
summary: |
  多行块标量不应被内联编辑破坏。
  如果用户要修改多行值，应进入完整源码模式。
quoted: "包含: 冒号与 # 井号的值"
single-quoted: 'It''s preserved'
custom-flag: true
custom-number: 42
mkp_relations:
- id: rel_demo_feeds
  type: feeds
  target: 复杂 Markdown 与知识工作流
  status: active
mkp_sources:
- asset: Agent 系统设计手册.pdf
  page: 12
---
# Properties 与无损 Frontmatter

这篇笔记专门验证标题下方的 **Properties**：默认折叠，只显示属性数量；展开后托管字段（`mkp_*`）只读，自定义字段可以按行编辑；没有改动的字节（顺序、引号、注释、多行块、未知字段）必须保持原样。

## 编辑约定

1. 修改标题时，同一次文档编辑更新首个 H1 与 `mkp_title`，其他 Frontmatter 字节不变。
2. 修改单行自定义属性时，只替换该字段的值，保留键、缩进与注释；不重新序列化整块 YAML。
3. 遇到多行块标量、嵌套对象或流式集合等无法安全内联编辑的值，属性面板标记为“源码中编辑”，不提供会破坏格式的输入框。
4. 任何保存都继续走现有 Revision / CAS；冲突时本地草稿保留，服务器版本不被覆盖。

> 原型中的修改只保存在浏览器演示状态，不会写入真实 Vault。

## 相关笔记

- [[复杂 Markdown 与知识工作流]]
- [[混合语言排版样例]]
- [[MindSpace 设计原则]]

