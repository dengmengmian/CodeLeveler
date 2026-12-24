---
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_lifecycle
mkp_type: note
mkp_title: Runtime 生命周期
mkp_status: active
author: "麻凡"
tags: [runtime, recovery]
---
# Runtime 生命周期

## 关键不变量

1. 没有终态事实的前台执行投影为 `unknown`，不能显示为 Running。
2. 恢复门禁的证据必须能到达客户端。
3. 未确认的外部副作用不得自动重放。

关联 [[Agent Runtime]]、[[发布与回滚策略]] 与 [[Memory Engine]]。来源参考 [[Agent 系统设计手册.pdf]] 第 12 页。
