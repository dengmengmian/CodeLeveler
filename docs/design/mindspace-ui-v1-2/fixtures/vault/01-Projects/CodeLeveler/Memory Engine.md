---
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_memory
mkp_type: note
mkp_title: Memory Engine
mkp_status: active
author: "麻凡"
tags: [memory, runtime]
mkp_relations:
- id: rel_memory_feeds_commit
  type: feeds
  target: 知识提交与审批
  status: active
---
# Memory Engine

Memory Engine 负责 Capture、Dream 与有界 Recall。每条持久记忆都保留来源与证据等级。

## 写入契约

正式知识写入必须经过 [[知识提交与审批]]。模型输出属于不可信输入，不能直接覆盖 Vault。

关联 [[产品架构]]、[[Agent Runtime]] 与 [[知识质量指标]]。
