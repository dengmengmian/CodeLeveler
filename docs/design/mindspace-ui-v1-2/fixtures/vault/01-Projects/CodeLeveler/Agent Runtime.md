---
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_runtime
mkp_type: note
mkp_title: Agent Runtime
mkp_status: active
author: "麻凡"
tags: [runtime, lifecycle]
mkp_relations:
- id: rel_runtime_depends_arch
  type: depends_on
  target: 产品架构
  status: active
---
# Agent Runtime

通用 Runtime 负责会话、执行、工具、恢复、权限与上下文，不预设 Git 仓库或特定业务领域。

- 工具只把结构化调用转发到能力与宿主权威。
- 取消请求只表达意图，按实际执行证据结算。
- 子 Agent 的生命周期、持久化与权限共用父任务边界。

关联 [[产品架构]]、[[Runtime 生命周期]]、[[Memory Engine]] 与 [[发布与回滚策略]]。
