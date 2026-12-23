# R6 Readiness（R5.1 更新）

## 结论

`R6_READINESS = BLOCKED`。R5.1 完成的是 macOS 本地单用户 V1 产品收口：Desktop 产品入口、真实 Obsidian 双向兼容、Organizer 成本优化、受控 Cutover/Backup/Restore、Token 账本、Release 规模基准。R6 的多用户/云端/跨设备前置仍未建设，且本轮明确不在范围内。

## R6 必要前置

1. **身份、认证与租户授权**：当前 Space 使用 local principal/owner + 本地绑定；需要独立身份提供方、会话/JWT/Token 生命周期、组织/租户/role 授权与资源边界（不能把本地 Space ID 或客户端声明当授权）。
2. **云同步与冲突协议**：当前本地单写者 lease + SQLite + Vault 是权威；云端需因果/版本/合并协议、离线重放幂等、跨设备 Forget tombstone 传播，确保旧端无法复活已遗忘数据。
3. **加密与密钥管理**：当前备份/数据库/SQLite 未做端到端加密；需要 KMS、静态加密、传输加密、备份加密与密钥轮换/撤销。
4. **分布式备份/恢复与迁移**：R5.1 manifest/verify/staging/displaced 为本地协议；需多写者快照、增量/去重、跨版本迁移、保留/合规删除策略。
5. **多用户配额与账单**：Token Ledger 仍是本地估算（model_requests，cost 仅配置 pricing 时估算）；需 Provider 账单对账、租户配额、审计与成本归因。
6. **跨平台与并发**：Windows/Linux Runtime/Desktop/TUI、跨客户端并发写、服务端隔离与可观测性（指标/告警/SLO）。
7. **产品决策**：默认后端（Legacy/MindSpace）切换策略、旧数据迁移/保留、合规保留删除、地区/语言 UI（Desktop 当前为中文 UI；知识内容支持 zh/en）。
8. **安全评审**：多租户威胁模型、密钥托管、审计日志、权限提升与数据边界独立审计。

## 已完成、可复用为 R6 基础的能力

- 唯一引擎/状态机/Commit Authority/CAS/Forget suppression；Space 级读取隔离与共享 state 隔离测试。
- 受控 Cutover/Rollback（配置开关原子写入、预检、幂等、数据保留，不迁移/不删除）。
- 一致备份（SQLite online backup + manifest BLAKE3 + 校验 + staging + displaced 保留 + Forget 复活阻断）。
- Token 账本 lane 拆解与时间/Provider/Model 聚合；cost 未知不伪造。
- Desktop typed protocol + IPC 边界校验；Obsidian 兼容的开放 Markdown/Vault 数据模型。
- 真实 Desktop/Obsidian/Provider/规模基准与可恢复 Soak 驱动（Phase 6 暂缓执行）。

详见 `remaining-gaps.md` 与 `executive-summary.md`。
