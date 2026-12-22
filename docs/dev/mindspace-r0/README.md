# MindSpace R0 — 现有记忆审计与架构定稿

本目录是 **MindSpace R0** 的交付物：在真实 CodeLeveler 源码（`c78171b74cdbe4b3860285ee9cf25080f61e2991`）上完成现有 Memory Engine 审计、复用边界、MindSpace V1 架构定稿、MKP V1 协议、存储一致性、产品接入、未来云端契约与 R1 实施计划。

**范围声明**：本轮只产出审计与设计，不包含任何 MindSpace 功能实现；不迁移旧记忆、不修改 `~/.leveler/memory/`、不替换已安装二进制。

## 文档索引

| 文件 | 内容 |
| --- | --- |
| [report.md](report.md) | R0 总结、真实工程身份、Gate 结论、风险、三个问题的回答 |
| [current-memory-audit.md](current-memory-audit.md) | 现有 `leveler-memory` 与 CodeLeveler 接入链路的源码级审计 |
| [reuse-and-coupling-ledger.md](reuse-and-coupling-ledger.md) | 逐模块 `REUSE / EXTRACT / REFACTOR / NEW / RETIRE` 台账与耦合清理 |
| [architecture-adr.md](architecture-adr.md) | 推荐架构（方案 B）与被否决方案、模块依赖图、调用链与生命周期 |
| [mkp-v1-spec.md](mkp-v1-spec.md) | MindSpace Knowledge Protocol V1：对象、ID、关系、来源、版本、审批状态机、Markdown Schema 与完整示例 |
| [storage-consistency.md](storage-consistency.md) | Vault / SQLite / 版本 / 外部编辑 / 并发写入 / 遗忘 / 恢复的一致性协议 |
| [codeleveler-integration.md](codeleveler-integration.md) | Session/Turn/Goal、Review、CLI/TUI/Desktop、客户端协议、旧系统切换与回滚 |
| [future-cloud-contract.md](future-cloud-contract.md) | 多租户、Space 映射、存储适配器、分布式租约与多设备同步契约 ADR |
| [r1-implementation-plan.md](r1-implementation-plan.md) | R1 可执行实施顺序、源码位置、接口变更、测试命令、风险回滚与进入 R2 条件 |
| [acceptance-matrix.md](acceptance-matrix.md) | R1–R5 正向、负向与故障恢复验收矩阵及当前证据状态 |
| [evidence/](evidence/) | 真实命令回执、源码身份、基线测试日志与探测记录 |

## 冻结的核心决策（详见各专项文档）

1. **架构**：采用方案 B —— `capabilities/leveler-memory` 继续作为通用 Memory Engine（抽取/重构可复用原语），新增可选能力 `capabilities/leveler-mindspace` 承载知识管理域（MKP、Vault、Proposal、Revision、来源、图谱、ACL）。不新增第三层通用契约 crate；不把 MindSpace 推入 Runtime 或 Coding Domain。
2. **真源**：
   - Vault（默认 `~/Documents/MindSpace/`）中的 Markdown 与附件 = 正式知识内容真源；
   - `~/.leveler/mindspace/state.sqlite` = 身份、版本、提案、任务、租约、遗忘、审计与调度真源；
   - `~/.leveler/mindspace/index.sqlite` = 可重建检索/图谱投影；
   - `~/.leveler/mindspace/revisions/` = 不可变的版本内容存储。
3. **身份**：Space / Node 使用稳定随机 ID（`sp_`、`nd_` 等），路径只是可迁移定位符；Node ID 写在 Markdown frontmatter 中并登记于状态库。
4. **关系**：`mkp_relations`（frontmatter，稳定目标 ID）是类型化语义关系的唯一权威；正文 `[[wikilink]]` 是 Obsidian 原生无类型链接，由正文拥有并单向投影进派生链接索引；二者不自动互相生成。
5. **人工编辑安全**：MindSpace 对 Vault 的自动写入一律经过 Proposal 与提交权威，并采用基于内容哈希的原子交换（CAS）协议；检测到外部并发修改时恢复用户字节并标记 `conflicted`，绝不覆盖。
6. **审批**：用户亲自编辑无需审批；低风险索引/明确元数据更新自动通过；修改用户原有判断、重要架构决策、合并/拆分/删除、敏感共享等生成 `pending` Proposal；拒绝过的提案按指纹抑制，不无意义重复生成。
7. **旧记忆**：Clean Start，不迁移。旧系统在 MindSpace 验收前保持运行；切换按工作区/会话路由到唯一后端，禁止新旧双写/重复注入；旧数据保留只读备份；可回滚到旧后端。
8. **调度**：复用现有 Capture/Dream 生命周期实现；Turn 结束异步 Capture，Task/Goal 结束或约 3 分钟空闲触发增量 Dream，每日维护，每周健康检查；进程关闭不假设后台运行，重启按持久游标补偿。
9. **云扩展**：所有对象与接口预留 `tenant_id / principal_id / space_id / owner_id / project_id / acl`；本地文件/SQLite 锁不当作分布式锁；云端通过适配器与带 fencing 的 Space 级租约迁移，不改变 MKP 语义。

## 当前 Gate 结论

| Gate | 结论 |
| --- | --- |
| SOURCE_AUDIT | PASS |
| REUSE_BOUNDARY | PASS |
| ARCHITECTURE_VALIDITY | PASS |
| MKP_CONTRACT | PASS |
| STORAGE_CONSISTENCY | PASS |
| HUMAN_AI_SAFETY | PASS |
| PRODUCT_INTEGRATION | PASS |
| CLOUD_EXTENSION | PASS |
| BASELINE_VALIDATION | PASS（本地确定性测试；真实 Provider/桌面 dogfood 为 NOT_TESTED） |
| R1_READINESS | PASS |

```text
R0_ARCHITECTURE_CLOSURE = PASS
EXISTING_MEMORY_BASELINE = PASS
MKP_V1_SPEC = READY
R1_IMPLEMENTATION_READINESS = READY
OVERALL_R0 = CLOSED
```

`OVERALL_R0 = CLOSED` 仅表示 R0 审计与设计闭环，**不表示 MindSpace 已实现或已通过产品验收**。
