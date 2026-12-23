# 真实 Dogfood 报告（3 自然日，Phase 6）

## 状态

**DEFERRED / NOT RUN（按用户指示暂缓）**

用户明确要求将 Phase 6（24h 稳定性 + 3 自然日 Dogfood）放到最后面做，并说"现在先不用做。记录暂缓就行。优先先功能都做完"。因此本报告**没有**真实 3 日 Dogfood 数据，不构成 PASS 证据；具体验收口径与准备资产见 `long-running-stability.md`。

## 本轮已完成的真实使用替代证据（不冒充 Day-level Dogfood）

以下为功能级别真实环境验收，均在隔离 HOME / 临时 Vault / 临时工作区完成，不触碰用户真实记忆数据与配置：

| 证据 | 类型 | 结果 |
| --- | --- | --- |
| `evidence/desktop-real/` | 真实 Electron + 真实 DeepSeek（`deepseek/deepseek-flash`）完整 UI 流程：Legacy→启用 MindSpace→真实 Agent 回合→审批/提交→新会话 recall→创建/验证备份→恢复→rollback→再启用→重启持久化；含 3 种窗口尺寸布局与明暗主题 | 运行结果见 `desktop-product-validation.md`（最终候选将重跑） |
| `evidence/obsidian/` | 真实 Obsidian 1.9.12 通过隔离 vault + CDP：批量导入/adopt/frontmatter 保留/wikilink/外部修改/自写无循环/移动/重命名/资产/tombstone/Graph/重复 reconcile 幂等/无循环写入 | 26/26 PASS |
| `evidence/organizer/` | 真实 Provider Organizer 124 样本 3 轮 A/B（基线 vs 优化 v3） | 已记录；含真实 Provider 单次传输失败样本 |
| `evidence/desktop-real/` 含 Usage Tab | 真实 Electron + DeepSeek 回合后 Token 与成本 UI 聚合显示 | PASS（截图与 evidence JSON） |
| `mindspace_r51_maintenance` | Runtime 类型化命令 `QueryMindSpaceUsage` 聚合/时间窗/未知成本语义集成测试 | PASS |
| `evidence/lifecycle/` | 真实 Provider 全生命周期 A/B（Disabled / Legacy / MindSpace） | 见 `lifecycle-token-ab.md`（部分：7 tasks × 3 modes，非 100/10 全矩阵） |

## 3 日 Dogfood 待做项

待 Phase 6 启动后补充：Day1 / Day2 / Day3 运行记录、任务与提案统计、错误/恢复事件、内容安全审计、成本/延迟、最终结论（PASS / PARTIAL / FAIL）。当前整体 R5.1 状态在 `remaining-gaps.md` 中标记为 Phase 6 延后。
