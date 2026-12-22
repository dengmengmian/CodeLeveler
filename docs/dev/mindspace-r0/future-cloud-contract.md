# Future Cloud & Multi-Tenant Contract（ADR）

- 状态：**Accepted（R0 契约预留）**；实现：不在 R1–R2；不得为未实现能力增加依赖或假适配。
- 目标：验证 MindSpace V1 的本地数据模型/接口没有结构性死路，为未来多用户、云端、多设备同步保留正确边界。

## 1. 决策原则

1. **本地优先单写者**：V1 是本地文件 + SQLite；不引入 PostgreSQL/Redis/Kafka/对象存储/分布式调度。
2. **数据语义先于部署**：所有 MKP 对象从第一天携带 `tenant_id / principal_id / space_id / owner_id / project_id / schema_version`；不把用户 ID 写死在知识文件路径中。
3. **物理存储可替换**：Vault 文件/附件、Revision 对象、State DB、Index 通过接口隔离；SQLite 主键与物理路径不绑定为外部身份。
4. **本地锁不是分布式锁**：只承诺本地多进程/多线程协调；云端必须提供真实互斥与单调 fencing 世代，不能把 WAL/文件锁/SQLite 行锁当跨机锁。
5. **禁止跨租户泄漏**：所有读取/检索/图谱/摘要/标题/计数路径都必须经过 tenant/space/ACL 过滤；失败默认拒绝。

## 2. 身份与 Space 映射

### 2.1 身份层级

```text
Tenant (tenant_id)
  └── Principal (principal_id: user / service / agent actor)
        └── Space (space_id, kind = personal | project | organization)
              ├── owner_id / project_id / ACL policy_id
              ├── Vault content store (Markdown/attachments)
              ├── State metadata (nodes/revisions/proposals/sources/tombstones/schedules)
              └── Index projection (search/graph)
```

- `Space` 是隔离基本单位；一个用户可有多个 Personal Space（本地默认 1 个）；项目 Space 可由组织拥有多个成员；Organization Space 从 V1 字段模型上就是多用户空间。
- `principal_id` 与 `owner_id` 分离：Space/Node 属于组织/项目时可转移所有者；`owner_id` 不是唯一权限判据，ACL 是。
- `tenant_id` 隔离组织边界；本地默认 `local`。云端 principal 由认证层注入，**不取自请求 JSON/模型输出/客户端自称**。
- 知识文件路径不含 tenant/user ID（Vault 可移植、Obsidian 兼容）；映射只在控制面元数据中。
- Git 项目身份（现有 `workspace.rs` 的 remote `org/repo` 归一化）只作为 workspace→Space 绑定的**解析键**，不是 Space/Node 的主身份；重命名 remote/迁移仓库需显式重绑。

### 2.2 多用户知识场景

| 场景 | 归属与权限 |
| --- | --- |
| 个人知识 | Personal Space，`visibility=private`；默认仅 owner/授予 principal 可读 |
| 共享项目知识 | Project Space；组织成员按 role（viewer/commenter/editor/approver/admin）映射 actions；写入/审批校验角色 |
| 跨 Space 发布 | 源 Space 生成发布 Proposal → 在目标 Space 创建新 Node（或只读引用源 Revision）；复制内容时记录 `published_from`/`derived_from` + 源 revision/hash/权限；引用模式只存指针并在查询时校验源权限，撤销即不可读 |
| 个人↔组织提升 | 显式 Proposal/授权把个人 Node 发布到组织 Space；生成目标 Space 新身份（或保留 `origin_node_id` 映射但不共享主键/权限） |

- 不假设每个 Space 只有一个 Owner；owner 可多/可组织。
- 跨 Space 关系（`target_space_id`）创建和读取均校验两端权限；未授权目标返回不可见（不泄露标题/存在性）。
- 共享/发布/策略变更需审批；ACL 变更记录审计并触发查询缓存/索引权限投影失效。

## 3. 存储适配器边界

`leveler-mindspace` 内部以端口（trait/模块接口）隔离物理实现；本地实现是唯一 V1 实现，不为假设的云实现提前引入依赖。

| 逻辑职责 | 本地 V1 实现 | 云端可替换实现 | 契约要点 |
| --- | --- | --- | --- |
| `VaultStore`（Markdown/附件文件） | 本地 FS + 原子交换 CAS + symlink/containment 校验 | 对象存储（S3 兼容）+ 内容寻址/版本桶 + 条件写（If-Match ETag/版本） | `read(hash/version)`、`write_if_base(path, base_hash, bytes) -> Applied|Conflict`、list、rename、delete；返回实际写入证据；不暴露真实路径给外部身份 |
| `RevisionObjectStore` | `<state_path>/revisions/objects/<blake3>` | 对象存储内容寻址桶 | `put_if_absent(hash, bytes)`、`get(hash)`、`exists`；不可变；可按 retention/forget 删除可达性受控对象 |
| `MetadataStore`（state） | `state.sqlite`（WAL/TRUNCATE） | PostgreSQL（事务、行级锁、约束、外键） | 事务 + 原子 CAS 状态迁移；Node/Proposal/Revision/Source/Tombstone/Lease/ACL/Schedule 表语义；主键用稳定 ID 而非物理路径 |
| `SearchIndex` | `index.sqlite` FTS5 + relation/link 投影 | 托管检索/搜索服务或 PG 全文索引 | 可从 Vault+State 全量重建；每文档带 `tenant_id/space_id/acl_version` 过滤；权限撤销需使投影失效 |
| `CommitLease` / `OperationLease` | 本地 `state.sqlite` singleton 行 + generation/expiry + PID 存活 | 分布式锁/DB advisory lock + fencing epoch（如 PG 行锁事务或带租约表）；单 Space 单写者 | 见 §5；取得租约与写入必须在同一致边界校验 generation |
| `Scheduler` | 进程内调度 + 持久游标（进程关闭不假设运行） | 云 Worker/定时任务读取持久游标与 due 表 | 任务幂等/租约/重试有界；多 Worker 不重复提交/处理同一 snapshot |
| `ModelGateway` | app 层 Provider | 云模型网关 | 能力/预算/配额由宿主控制；模型输出仍不可信，仅产 Proposal；证据分级不可由模型提升 |

接口约束：

- 本地 `VaultStore::write_if_base` 的 CAS 交换语义是统一的“并发安全条件写”抽象；云对象存储用条件写/版本号实现同等语义；调用方（Commit Authority）不区分后端。
- 不在 capability 内 `match` 后端类型；适配器实现由宿主组装注入；SQLite 专属 PRAGMA/journal 逻辑被封装在本地实现。
- 文件系统路径只存在于本地 `VaultStore` 实现与 UI 展示字段；MKP 对象、关系、索引只引 node_id/space_id/相对 locator；不把 `state.sqlite` 主键、WAL、文件锁语义泄露到协议或云 API。

### 3.1 SQLite → 未来 PostgreSQL 职责映射

| SQLite 概念 | 云端映射 |
| --- | --- |
| 单 `state.sqlite` WAL 事务 | PostgreSQL 事务；`space_id` 分区/行级租户隔离；RLS 可作为纵深防御，但应用层仍过滤 |
| `singleton` 锁表 + generation | 租约表 `(scope_key unique, owner, epoch bigint, expires_at)` + `UPDATE ... WHERE epoch=?` 或 advisory lock + fencing；提交在事务内校验 epoch |
| `capture_*` / `consolidation_*` job 表 | 同名语义表（加 tenant_id/space_id），Worker 通过带租约的 `FOR UPDATE SKIP LOCKED` 领取；fencing 防止暂停 worker 晚到提交 |
| `index.sqlite` FTS5 | PG 全文/外部检索服务；包含 space/ACL 过滤字段；重建作业幂等；不把 chunk 行作为知识真源 |
| `revisions/objects` 本地目录 | 对象存储桶（内容寻址/content_hash）；版本元数据仍在 DB；防止跨租户对象探测（key 前缀/签名访问） |
| 本地文件监听/Reconcile | 云上无本地编辑器时以 API/同步客户端提交为准；Sync ingress 写入走同一 Commit Authority；冲突走同样的 Proposal/conflicted |
| 本地文件权限/symlink 检查 | 由 `VaultStore` 适配器/对象键校验替代（禁止 `..`、跨 bucket 路径、非法 key） |

## 4. 多 Worker 并发与单写者语义

- 每个 Space 维持 **单一逻辑写者**（writer lease）或对 Node/资源粒度的乐观并发 + fencing；V1 本地以 Scope commit lease 强制单写者。
- 多 Worker 场景：
  - Capture Worker、Dream Worker、Commit Worker、Maintenance Worker 是不同角色；不共享同一内存状态；通过 MetadataStore 失火/claim/lease 协调；
  - Dream 生成的 Proposal 在生成阶段可并行读取/规划，但状态提交与 Vault 写必须取得 Space commit lease 并校验 epoch；
  - 同一 Proposal 的审批/提交任意重复请求幂等（decision_id / intent_id / content_hash）；
  - 租约过期不自动等于原持有者停止：必须使用 generation fencing，旧 epoch 的写事务被数据库条件更新拒绝（不能靠删除锁文件）。
- 失败恢复：Worker 崩溃后租约到期/心跳丢失可回收；不确定性结果先读事实（intent + Vault hash + DB 状态）再决定 roll-forward/rollback/conflicted；不自动重放未知外部写（模型/Provider 调用失败则结果未知，不重放已发送工具副作用；知识提交幂等可安全恢复）。
- 绝不把模型文字/客户端声明当租约/权限/提交完成证据。

## 5. 多设备同步与版本冲突

### 5.1 同步模型

- V1 本地：用户可能自行用第三方同步 Obsidian Vault；系统明确要求**不同步活动 SQLite**（`state.sqlite`/`index.sqlite` 禁止放同步目录）。
- 真正多设备（未来云）：
  - 设备同步 Revision/Operation 日志或通过云端 MetadataStore 提交；设备离线编辑产生本地 `external_edit`/Proposal 候选，不直接覆盖云端；
  - 冲突基于 `parent_revision_id` + `base_content_hash`：基线不匹配 → `conflicted`（保留双方字节/证据），不静默 last-writer-wins；
  - 文件同步层若只同步 Vault：设备 A/B 都经 Reconcile 生成各自的 external Revision；同步来的文件需与云端/本地历史比对（hash 不匹配 base → 冲突/新 Revision，冲突显式）；检索索引随后重建；
  - 删除/遗忘传播：tombstone 同步优先，带生成时间/因果版本；任何设备/缓存/索引不得用旧副本复活被遗忘内容；clocks 不可靠时用 revision/tombstone 逻辑时钟与版本向量/因果依赖（至少单调 revision/操作序号），不凭墙钟 last-write-wins；
  - 设备重连先从持久 cursor 拉增量，再 Reconcile 本地，再接受新提交；同步失败返回未知/重试，不宣称同步成功。
- 冲突结果必须是可用事实：用户看到两个版本/提案（diff）并可选择生成新 Proposal 解决，原内容不丢。

## 6. 用户删除、遗忘、导出与权限撤销

- **导出**：用户可按 Space 导出 Vault（Markdown/附件）+ 结构化元数据（Node/Relation/Source/Revision manifest/Proposal 历史如允许）；导出不得绕过 ACL；导出文件不含其他租户/Space 内容；敏感凭据不落盘；导出 operation 审计。
- **遗忘/删除**：
  - 本地流程见 `storage-consistency.md`；云端需传播 tombstone 到副本、索引、缓存、备份策略（备份到期清除/可验证删除标记）；共享/发布副本是否连带删除需在发布时记录权限/保留策略并显式告知（引用模式立即失效；复制模式生成撤销/清理任务）。
  - Revision 可达性清理：删除被遗忘内容对应的对象（引用计数归零）；审计只留不含正文的最小记录。
- **权限撤销**：
  - 撤销后新请求拒绝；已建立的查询缓存/索引文档带权限版本并失效；长时令牌/会话不影响权限检查（每次读取按当前 ACL）；
  - 共享链接/跨 Space 引用在源权限撤销后不可访问（引用模式）或按发布策略清理（复制模式）；
  - Principal 离开组织：所有权转移需显式操作；其个人 Space 与新组织 Space 隔离，不泄漏先前访问数据；
  - 离线副本在下次同步收到撤销/tombstone，按 local 权限与同步策略收敛。

## 7. ACL / 租户隔离的校验点

必须在以下位置强制过滤，不以 UI 隐藏替代：

1. 所有 `MetadataStore` 查询（Node 列表、Proposal、Revision、Source、Search 结果 join）带 `tenant_id + space_id + ACL`；
2. `SearchIndex`/图谱/计数/标题摘要投影均带租户与权限戳，检索后再次核对（防索引滞后）；
3. 跨 Space 关系/发布/查询显式校验双方权限；
4. 附件/导出/下载校验 Space 与文件归属，key 不暴露内部物理路径；
5. 多 Worker/后台任务使用请求的 Space/tenant 上下文，禁止全局扫描结果写回错误 Space；缓存键含 tenant/space；
6. 日志/错误/遥测不含其他租户正文/标题/路径；对外错误不暴露内部路径/堆栈/DB 语法。

## 8. 为 R1 设定的边界（不提前实现）

- R1 必须实现/保留：
  - MKP 对象的 `space_id/tenant_id/principal_id/owner_id` 字段与稳定 ID；
  - Space 注册表与 `space_id` 作为状态/索引/队列的隔离键；
  - 存储访问经接口化模块（即使只有本地 FS + SQLite 实现）；
  - 所有查询/提交显式携带 Space 上下文；AccessPolicy 检查函数即使本地仅单用户；
  - Commit Authority/租约 generation 语义不依赖 UI/模型声明。
- R1 不得：
  - 引入 PostgreSQL/Redis/Kafka/对象存储 SDK 依赖；
  - 实现云同步/WEB 多用户 API；
  - 让本地 SQLite 锁语义泄漏进 MKP wire 协议或承诺跨机互斥；
  - 在 Vault 路径中写死用户/租户 ID。

## 9. 待未来验证的开放问题（非阻断，标明未验证）

- 对象存储条件写与本地交换语义在极端网络丢包下的等价性需要真实云实验验证；
- 分布式租约时钟漂移/暂停 Worker 的 fencing 已有设计，但需真实多 Worker 故障注入验证；
- 多设备文件同步层（用户第三方同步工具）不合作时的墓碑传播与冲突体验需 E2E 验证；
- 云端索引的 ACL 实时失效与大规模租户隔离性能需负载测试；
- 以上均未在 R0 实现或实测，不得视为已验证能力。
