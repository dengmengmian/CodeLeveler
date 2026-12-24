---
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_design
mkp_type: note
mkp_title: MindSpace 设计原则
mkp_status: active
author: "麻凡"
tags: [design, principles]
mkp_relations:
- id: rel_design_references_arch
  type: references
  target: 产品架构
  status: active
mkp_sources:
- asset: Agent 系统设计手册.pdf
  page: 12
---
# MindSpace 设计原则

1. 编辑器与阅读区是主内容，AI 不抢控制权。
2. 证据始终可见，模型派生结果明确标注 `model_derived`。
3. 一次审批绑定一个明确动作，结果未知时不自动重放。
4. 标题、属性、正文同源；未触碰的字节保持原样。

关联 [[产品架构]]、[[复杂 Markdown 与知识工作流]]、[[图谱交互与有界投影]] 与 [[资料阅读器规范]]。证据见 [[Agent 系统设计手册.pdf]] 第 12 页。
