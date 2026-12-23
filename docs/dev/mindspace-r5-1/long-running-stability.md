# 24h 稳定性与 3 自然日 Dogfood（Phase 6）

## 状态

**DEFERRED（按用户指示暂缓，不计为 PASS / CLOSED）**

用户在本任务执行中明确指示：

> "Phase 6：24h 稳定性 + 3 自然日 Dogfood 这个放到最后面做。"
> "现在先不用做。记录暂缓就行。优先先功能都做完"

因此本阶段没有运行 24h 常驻 soak，也没有执行 3 个自然日的真实 Dogfood。本文记录已准备的可执行方案、脚本入口与验收口径，供后续在功能/门禁收口后单独执行；任何指标不得用短时运行冒充。

## 已准备资产

| 项 | 状态 | 说明 |
| --- | --- | --- |
| Soak 驱动脚本 `scripts/r51_runtime_soak.py` | 已编写，**未执行** | 隔离 HOME；启动 `leveler serve --ready-json`；周期性 Vault Note 编辑（新增/修改/删除）+ `leveler mindspace notes/revisions` CLI 查询；周期备份 create/verify；采样 Runtime 进程 RSS/FD/SQLite `integrity_check`/WAL 大小；输出 JSONL 日志与最终 JSON 摘要。默认时长 24h，间隔可配置（短跑用于调试脚本）。 |
| 3 日 Dogfood 方案 | 设计已记录，**未执行** | 见下 |
| 判定阈值 | 已定义 | 见下 |

脚本需要真实 Provider 环境变量时不会打印 key；本轮未启动真实 24h 进程。

## 24h Soak 验收口径（待执行）

- 时长：连续 24 小时（≥86,400s），期间 Runtime / daemon 进程不退出、不重启。
- 注入负载：真实 Vault（隔离临时 HOME，非用户数据）周期性外部编辑、删除、重命名、资产更新；Capture/Dream/Organizer/Index/Watcher 持续工作。
- 指标门槛：
  - 进程存活率 100%，无 unhandled panic / OOM / 进程重启；
  - SQLite `PRAGMA integrity_check` 周期与结束均 `ok`；
  - FD / RSS 无持续单调泄漏（结束相对稳态增长有界）；
  - 无重复提案/循环自写/无限重试风暴；
  - Watcher 事件不丢关键外部变更，索引与 Vault 最终一致；
  - 备份创建/校验成功，恢复演练成功（如时长允许）；
  - Provider 传输失败只导致可重试/未知语义，不产生假成功。
- 输出：`docs/dev/mindspace-r5-1/evidence/soak/soak-<ts>.jsonl` + 摘要 JSON + 报告更新。

## 3 自然日 Dogfood 验收口径（待执行）

- 使用真实候选二进制（最终 Release/候选 commit），真实隔离或受控个人 Vault；连续 3 个自然日实际使用（真实模型 Provider、真实 Desktop/TUI/CLI/Obsidian 流程）。
- 记录：每日运行时段、真实任务类型、Capture→Dream→Organizer→Proposal→Commit 成功率、误提案/拒绝/回滚次数、内容丢失/损坏/复活事件（必须为 0）、延迟与 Token/成本、用户纠错/冲突次数、关闭/重新打开/重启一致性、Obsidian 互操作。
- 准出：3 日内零数据丢失/零安全越权/零假成功；失败与未知结果如实记录；未达标不宣称完成。

## 未验证声明

- 24h 稳定性：**未验证（DEFERRED）**。
- 3 自然日 Dogfood：**未验证（DEFERRED）**。
- R5.1 的闭合依赖其余已完成的功能/回归门禁；Phase 6 在功能收口后单独执行，不因本文件延后而改变既有 PASS 结果。
