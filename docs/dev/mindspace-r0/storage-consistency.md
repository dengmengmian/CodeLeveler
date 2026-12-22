# Storage & Consistency Architecture

状态：R0 定稿（实现属 R1/R2）。适用范围：本地 V1；云端适配边界见 `future-cloud-contract.md`。

## 1. 根目录与真源

### 1.1 默认配置

```toml
[mindspace]
enabled = false
vault_path = "~/Documents/MindSpace"   # 可配置，允许任意本地挂载盘/外置盘
state_path = "~/.leveler/mindspace"    # 可配置，建议本机可靠磁盘
```

```text
<vault_path>/                             可直接打开、可用 Obsidian 编辑
├── 首页.md
├── 00-收件箱/
├── 01-项目/
├── 02-领域/
├── 03-知识/
├── 04-资料/                               PDF / 图片 / DOCX / TXT / 附件
├── 05-导航/
├── 90-模板/
├── .mindspace/space.json                 可选只读定位提示（非授权/非唯一真源）
├── ... 用户扩展目录（任意深度 Markdown 均会被索引，忽略点目录）
└── .obsidian/                             Obsidian 自有配置，MindSpace 不修改

<state_path>/                            不影响 Vault 可携带性
├── state.sqlite                         权威运行状态（身份/版本元数据/提案/租约/审计/遗忘/调度）
├── index.sqlite                         可重建检索与图谱投影（FTS/关系/链接/chunk）
├── revisions/
│   └── objects/<blake3>                 不可变版本内容块（按 hash 去重）
├── backups/                             备份/迁移快照（实现保留）
└── conflicts/                           提交冲突保留的候选/诊断数据（不覆盖用户文件）
```

硬约束：

- **禁止**把 `state.sqlite` / `index.sqlite` 放进 Vault 或任何多设备同步目录（iCloud/Dropbox/OneDrive/同步盘）。配置校验：`state_path` 不得等于/位于 `vault_path` 内；检测到已知同步目录或网络文件系统时给出明确配置错误（或按策略拒绝写，不静默降级为不可靠锁）。`sqlite_journal` 的 WAL/TRUNCATE 选择继续复用，但网络 FS 上不提供跨机共享锁证明；MindSpace 本地多进程写要求本地文件系统。
- Vault 对用户完全可读、可迁移；删除/更换 `state_path` 不删除 Vault；删除 Vault 不自动删除 `state_path`（保留审计与可恢复 Revision）。

### 1.2 真源层级（不可混用）

| 层级 | 位置 | 可否重建 | 内容 |
| --- | --- | --- | --- |
| 正式知识内容 | Vault Markdown + 附件 | 源本身 | 正文、frontmatter 身份/关系/来源引用 |
| 身份与历史/审批真源 | `state.sqlite` + `revisions/` | 否（必须备份） | Space 注册、Node↔path/当前 revision、Relation/Source 元数据、Proposal 状态/决策、Operation/Lease、Tombstone、Suppression、Schedule cursor、Audit |
| 派生索引 | `index.sqlite` | 是（全量扫描+状态库重建） | chunks/FTS、wikilink 投影、语义 relation 投影、图邻接、健康视图缓存 |
| 模型/上下文投影 | 内存（turn 级） | 是 | 有界 brief/检索结果；不是持久真源 |
| 旧 Memory | `~/.leveler/memory/` | 不归 MindSpace | 不读写（Rollback 时旧后端仍可用） |

一致性规则：

- Vault 文件内容变化必须对应一条 Revision（内部提交或外部编辑采纳）。当前 Node 的 `content_hash` 必须等于 Vault 中对应路径字节 hash；不一致即健康异常，可观测。
- 状态库中的 `current_revision_id` 指向 `revisions/objects/<hash>` 中的不可变字节；提交前确保目标 blob 已持久化。
- 任何派生索引缺失/损坏不阻塞 Vault 读取；重建可恢复，但不得反过来成为 truth。

## 2. 写入协议（唯一 Commit Authority）

所有内部写入（Proposal 应用、用户通过 Desktop 编辑、元数据补全、迁移）走同一个 `KnowledgeCommitAuthority`。模型工具不能直接写受管 Vault。

### 2.1 前置：CAS Exchange 协议（防覆盖外部编辑）

目标：**当 Obsidian 正在编辑 Markdown/保存，而 Dream 准备修改同一文件时，绝不永久覆盖用户已保存的字节**。

不使用 advisory lock 作为安全依据（Obsidian/外部编辑器不遵守）。POSIX 没有按内容原子 CAS 的 rename，因此采用“原子交换 + 交换后核对，不匹配则原子换回”：

1. **读取 base**：读取目标文件全部字节（有界）并计算 `base_hash = blake3(bytes)`；记录 `base_revision_id`。若目标尚不存在，记录 base=null（仅允许创建 Proposal/低风险新建）。
2. **生成候选**：基于 base、frontmatter、Proposal changes 生成新完整字节（保持未改动正文/frontmatter/用户字段）；计算 `new_hash`，校验 ≤ 大小上限、UTF-8、无 secret、路径安全。
3. **持久化候选与意图**：先在 `revisions/objects/<new_hash>` 写入候选 blob（temp+fsync+rename/persist_noclobber，已存在则校验 hash 一致）；在 `state.sqlite` 写入 **commit intent**（proposal_id、base_hash、new_hash、目标路径、操作 id、lease generation、状态 `prepared`），并提交事务；同时保存候选临时文件（同目录或 state 暂存）并 fsync。
4. **原子交换**：
   - macOS：`renameatx_np(AT_FDCWD, tmp, AT_FDCWD, target, RENAME_SWAP)`（或等价原子交换 API）；
   - Linux：`renameat2(..., RENAME_EXCHANGE)`；
   - Windows：`ReplaceFileW`（带 backup 文件）或等价可校验替换；若平台无交换原语，用“重命名目标到唯一 backup → rename 候选到目标 → 校验 backup”，失败则恢复 backup；
   - 回退路径（无平台原语）：先校验 base hash，再原子 rename 候选；随后重新读取 displaced/backup 内容校验，窗口内冲突通过 backup 恢复。
5. **交换后核对**：读取被换出的旧文件字节（交换后位于 tmp 路径；Windows 为 backup），计算 `displaced_hash`：
   - `displaced_hash == base_hash`：正常成功。若目标原来不存在，确认新建路径归属。
   - `displaced_hash != base_hash`：说明外部编辑器在步骤 1 之后已经写入新内容（或文件被外部替换）。**立即再次原子交换回原位**（或从 displaced/backup 原子恢复），恢复外部用户字节；删除本次候选/临时；把 Proposal 标 `conflicted`（记录 base_hash/displaced_hash/new_hash 证据与诊断，不把冲突静默丢）；不写任何成功 Revision。若恢复交换失败，则数据留在 `conflicts/` 并标记 critical error，绝不宣称成功/覆盖。
6. **提交状态**：确认文件新内容在盘上且 hash=new_hash 后，在同一 state 事务中写 Revision 元数据（parent=base_revision, hash=new_hash, blob_ref）、更新 Node 当前指针/path hash、更新关系/Source 投影；标记 intent `published`、Proposal `applied`（或提交中状态），释放 lease。
7. **索引/投影收敛**：更新 `index.sqlite`（可在状态事务后异步/无锁重建条目；如失败可重建，不阻塞知识提交成功，但要有可重试队列/健康告警）。若需要生成受管页面（如首页导航区），同样经交换协议与 Revision 记录，不直接覆盖用户正文。

设计说明：

- 外部编辑在窗口内发生后，用户最新字节被换回；本次自动改动放弃并转 `conflicted` 供人工重提，不会静默覆盖。
- 若 Obsidian 在更晚时刻用其内存中的旧缓冲区保存，覆盖了 MindSpace 刚成功写入的内容：下一次 Reconcile 会看到文件 hash 变化并记录一条 `external_edit` Revision（保留 MindSpace 的上一 Revision blob）；这是“外部用户编辑优先”，历史两条都保留，不会被误判为丢失；健康/提示可显示该节点刚被外部修改。
- 读快照仅用于 UI/乐观提示；安全判定是持久化 base hash + 交换核对。

### 2.2 Intent 恢复（崩溃安全）

`state.sqlite` 中 `commit_intents`（或等价）至少含：`intent_id, proposal_id?, space_id, node_id?, target_path, base_hash?, new_hash, candidate_blob, temp_path, lease_generation, phase(prepared|exchanged|published), created_at`。

启动/打开 Space/定期 Reconcile 时逐条处理 `prepared/exchanged` intent：

| 盘上文件实际 hash | 判定与动作 |
| --- | --- |
| == `new_hash` | 交换已发生；补写 Revision/Node/投影/Proposal 状态（roll-forward），清理临时/旧备份 |
| == `base_hash`（或 base 为 null 且目标不存在） | 交换未发生；清理临时文件，标记 intent aborted；Proposal 可重试/保持 approved/pending 由策略决定 |
| 其它 hash（第三方编辑） | 外部内容优先；保留外部文件；把候选 blob 归入 `conflicts/`；Proposal→`conflicted`（记录证据）；不改写用户文件 |
| 文件缺失且原本存在 | 不自动重建；`conflicted`/health 报缺文件；保留 base blob 供用户恢复 |

始终先完成状态对账再接受新的写 lease；无法判定安全的 intent 不自动重放。

## 3. 人工编辑、监听与 Reconcile

### 3.1 触发

- 文件监听（OS 事件 FSEvents/inotify/ReadDirectoryChangesW）做防抖快路径；监听失败或不可用（网络/外置特殊 FS）时退化为周期扫描 + 手动 `reconcile` + 启动扫描。
- 任何 state 读取（UI 查询/检索/Session brief 生成）前可做轻量版本检查；写入前必做目标文件 hash 校验。
- 启动、配置切换、Vault 路径变化、迁移、恢复后必须全量 Reconcile。

### 3.2 扫描范围与安全

- 遍历 Vault 根（限制目录项/发现数量，参考既有 `MAX_DIRECTORY_ENTRIES=100_000`、`MAX_DISCOVERED_FILES=10_000` 的显式保护并报告超限而非静默截断），忽略点目录、`.obsidian/`、`.trash/`、`.mindspace/`、配置忽略项；不跟随符号链接逃出 Vault；只处理普通文件。
- 文件读取有界（Markdown 256KiB；附件解析按类型上限），超限记 warning/health，不截断覆盖。
- 解析 frontmatter 失败/非 UTF-8/未知高版本 `mkp_version` → 保留原文件不动，标记 `parse_error`/`unsupported_version`，不参与关系/索引写入，不自动修复。

### 3.3 全量/增量 Reconcile 算法

1. 读取 state 中该 Space 的 `nodes`（node_id ↔ path ↔ current_hash ↔ revision）、`relations`、`sources` 注册；加载磁盘清单（path → stat/hash）。
2. 对每个已知 path：
   - 存在且 hash 未变 → 若 path 未变，跳过（可检查 mtime 但不信任 mtime 做内容判断）。
   - 存在且 hash 变化 → **外部编辑**：读取旧版本（若当前 hash 的 blob 不在，则以 state 已知 current hash 对应 blob 应已存在；若缺失记录 health）；保存新字节 blob；创建 `external_edit` Revision（parent=current_revision，author=external/user）；更新 Node 当前版本/解析 frontmatter/关系/来源/索引。若内容删除了 frontmatter 的 `mkp_node`：不立即当作新文件，保留原 node_id 绑定并标记 `identity_missing`，后续安全补全/提示修复。
   - 不存在 → 加入 missing 候选；先经防抖/宽限（避免编辑器原子保存临时消失）再确认；在其它路径找同 node_id/同 hash 移动；无法匹配时标记 Node `missing`/`deleted_external`（保留 Revision，不立刻物理删 blob；是否墓碑/遗忘由用户或策略决定）。
3. 对每个新 path（未登记）：
   - 有合法 `mkp_node`：若该 ID 已绑定其它现存 path → **重复 Node ID 冲突**（不改任何文件：记录 `identity_conflicts`，两份文件都保留并可读索引，但不自动选主；提供用户解决 UI/命令：A) 为副本分配新 ID；B) 合并提案；C) 忽略副本路径）。
   - 无 `mkp_node`：
     - 若 path 匹配某 missing 节点且 hash 相同 → 视为移动（更新 path，无需新建 ID）；
     - 若内容与最近 missing 的旧 blob hash 相同 → 可判定移动/复制（复制保留原节点并作为新文件采用；移动需唯一匹配）；
     - 否则 **采用（adopt）**：分配新 `node_id`（`nd_...`），解析标题/类型（默认 `note`），写入最小 frontmatter（`mkp_version,mkp_space,mkp_node,mkp_type,mkp_title,mkp_status,mkp_created,mkp_updated`）——写入使用 §2 的同款 CAS exchange；若文件在读取后被修改/只读/写入冲突，放弃写回，保留“未采用文件（pending_adopt）”记录，下次重试，不覆盖、不阻塞。
     - 用户原正文/H1/其它 frontmatter 字段逐字节保留（仅在最前插入/补全 YAML 块）。
4. 对已有 Node 的 frontmatter 解析：更新 title/type/status/tags/aliases/`mkp_sources`/`mkp_relations`（typed relation 权威）；缓存正文 Wikilink 与 Markdown 内部链接解析结果（目标 Node/未解析）；更新索引。
5. 更新 `index.sqlite`（或标记 dirty 供重建）：chunk/FTS、节点属性、relation 边、wikilink 边、unresolved、缺失/冲突健康表。
6. 若过程中检测到 `commit intents`，先按 §2.2 收敛；Reconcile 自身不自动应用 `pending` Proposal，只修正体现宇宙。

### 3.4 重命名与移动识别

- 优先按 frontmatter `mkp_node` 识别（移动/重命名不改身份）。
- 无 node_id 的已登记文件（罕见：frontmatter 被删）按 path+缺失匹配/hash 匹配决定；多义匹配（同 hash 多个）不自动移动，报告需确认。
- 外部移动+修改同时发生且无 node_id：可能视作“旧删除+新采用”；报告可能身份变化；保守不自动合并。
- 关系引用 `node_id`，不受移动影响；Obsidian Wikilink 目标解析按新路径/别名重算，断链进入健康报告；不会自动重写正文链接（除非用户/提案批准修复）。

### 3.5 断链与健康检查

- **Broken links**：`[[...]]` 无法解析到任何 Node/附件；`mkp_relations` 目标不存在/被删/跨 Space 不可见；Source artifact 缺失或 hash 不符；frontmatter 解析失败；重复 node_id；Vault 文件缺失但 state 有 active Node；state 引用 blob 缺失；当前 hash 不一致；处于 `pending_adopt`；revisions 对象缺失/损坏。
- 每周健康检查生成报告（持久化快照/计数），可通过 UI/CLI 查看；修复动作（补 ID、重建索引、清理孤儿）均显式且可审计。

## 4. 并发与多进程

| 并发方 | 协调机制 | 保证 |
| --- | --- | --- |
| MindSpace 写（Proposal 提交/用户编辑/补全 frontmatter） | `state.sqlite` IMMEDIATE 事务 + Scope commit lease（owner/generation/expiry + PID 存活，复用共享引擎）+ intent | 同 Space 单写者；lease generation fencing 拒绝过期写；跨 Space 行级隔离但同一 SQLite 单写者串行（本地性能足够；未来 PG 行锁） |
| 外部编辑器（Obsidian） | 无锁；CAS exchange + 交换后核对 + Reconcile | 不永久覆盖已保存字节；冲突转 conflicted；晚到保存形成 external Revision，不丢历史 |
| Reconcile | 也申请短 commit lease（或与提交互斥的写锁） | 不与提交同时修改同一 Node 状态；读可并发（WAL） |
| 读取方（搜索/UI/注入） | 只读连接/快照；读 state 与 blob | 不阻塞写；不暴露半提交（以状态事务提交为准） |
| 旧 legacy Memory 后端 | 路由保证同一 workspace 只启用一个后端；无共享 state/vault 写 | 无新旧双写/重复注入 |

注意：

- 纯 SQLite 锁不是分布式锁；本地多进程依赖同一本地 DB 与文件系统锁语义；网络/同步盘不被当作安全协调媒介。
- 任何写入状态在事务里更新 `generation`/fence；持有过期 lease 的 worker 的所有提交被拒绝。
- Model/UI 不得持有写锁跨越模型调用；Dream 先在 lease 外或短 lease 下生成 Proposal，提交时再获取短 lease 验证；当前 engine 的 claim lease 模式继续复用，但 Proposal 提交使用独立 commit lease 世代校验（或在同一 operation lease 下手动批准需要重新获取短提交 lease；R1 设计中明确二者不得交叉持有过久）。

## 5. 删除、遗忘与派生数据清理

### 5.1 区别

- **归档/普通删除**：用户把知识标记 `archived` 或删除文件/逻辑删除。保留 Revision 与历史；默认不注入，不参与 active 图；可由用户恢复（新 Revision）。
- **Forget（遗忘）**：用户明确要求（隐私/错误/过时/用户请求，复用 `ForgetReason` 语义）；绑定精确证据（Node + revision/content hash 或 Observation/Source ID + hash）；写 tombstone → 清理 → 对账；不可被自动流程复活。

### 5.2 流程

1. 校验请求者权限与 `expected_content_hash`/revision；绑定目标。
2. 在 `state.sqlite` 事务写 `tombstones`（`tombstone_id, space_id, target_kind(node|observation|source), target_id/path, content_hash, reason, created_at, purge_revisions bool`）+ `audit`；状态 `forgotten`；标记活跃 lease 时拒绝（与现有 maintenance 兼容）。
3. 移除 Vault 文件（若存在且 hash 与证据匹配；不匹配则 quarantine 记录而不删除，报告冲突）——使用与提交一致的原子/恢复规则（先 tombstone 再 unlink，崩溃在中间由 Reconcile 收敛）。
4. 从 `index.sqlite` 删除 chunk/FTS/relation/link 投影；从注入/检索/brief/图查询过滤；从 pending Observation 队列排除；为 capture/dream/proposal 添加 suppression。
5. **派生数据**：
   - 被 forget Node 拥有的关系随文件消失；指向它的关系在投影中标记 dangling 且不返回内容；健康报告；
   - `revisions/`：普通理由可保留/按策略归档；`reason=privacy` 或用户要求彻底清除时，删除不再被其他活跃 Node/审计所需引用的 revision blobs 与 metadata 内容，保留最小 tombstone（ID/hash/reason/time，不保留正文）；共享内容寻址 blob 若仍被其他 Node 引用则不删除（引用计数/可达性检查）；
   - `state.sqlite` 中不保留被遗忘正文（Proposal 正文/记录若包含被遗忘文本，按隐私清理或脱敏标记；审计保留事件因果而不留原文）。
6. **删除后重新采集**：`tombstones` + `forgotten_fingerprints`（归一化内容 hash/source 指纹）在 Capture 入库、Dream 生成 Proposal、Vault Reconcile 采纳、用户手动创建检查时过滤；相同事实自动重现会被抑制并记录；用户显式重新创建/解除抑制可恢复（生成新身份/Revision 并记录操作）。
7. 失败/崩溃恢复： tombstone 已 committed 而文件未删 → 打开时 Reconcile 完成删除（hash 匹配）或 quarantine（不匹配）；文件已删 tombstone 未提交不会发生（先写库后删文件）；索引未清则重建/过滤；不能出现“UI 已删但捕获仍能复活”。

## 6. 备份、恢复与损坏处理

- **备份单元**：Vault + `state_path`（`state.sqlite` + `revisions/` + backups）必须一起备份；`index.sqlite` 可不备份（但可一起）。
- 迁移/升级 state schema 前创建一致快照（SQLite `VACUUM INTO`/备份 API；checkpoint WAL 后复制；文件锁防并发写）；记录 schema 版本与二进制版本；失败可回滚备份。旧二进制遇到新 schema 的明确拒绝策略。
- **Vault 移动/换盘**：更新唯一配置 `vault_path`（或 Space 注册路径）；不必改 Node ID；启动 Reconcile 用 frontmatter `mkp_node` 复核并重映射 path；关系/来源/版本全部保持。若只复制 Vault 不含 state：新 Space 可从 frontmatter 重建 Node 身份（保留 ID）与索引，但 Revision 历史/Proposal/审计/初始属性丢失 → 必须报告降级，不伪造历史；可重新关联原 state 或用户确认新 Space。
- **state 丢失**：Vault 仍可读可迁移；用 frontmatter 的 `mkp_space/mkp_node` 重建最小身份与当前版本（首次观察为 adopted revision），报告“历史/提案/审计不可恢复”；不允许静默清空后冒充完整恢复。
- **index 丢失/损坏**：删除/重建；在重建完成前检索/图谱查询返回明确未就绪或降级状态，不返回假“无结果”。从 Vault+state 全量重建可验证：索引节点数/关系数一致。
- **Vault 文件损坏/非法 UTF-8**：不自动修复/覆盖；隔离到健康报告；附件的哈希校验失败标记损坏不参与引用。
- **修订 blob 损坏/缺失**：当前版本若与 Vault 一致仍可读；缺失历史报告不可恢复；不得伪造旧版本内容；影响恢复/回滚的操作返回明确错误。
- **冲突残留**：`conflicts/` 保存被交换出的候选/证据，按配置保留；不自动应用到 Vault。

## 7. 两个必答问题

### Q：当 Obsidian 正在编辑 Markdown，而 CodeLeveler 的 Dream 同时准备修改该文件时，如何保证不会覆盖用户内容？

1. Dream 模型不直接写文件；它只产 Proposal。高风险对用户原内容的修改必须先审批，自动审批仅限明确低风险。
2. 即使自动提交，Commit Authority 先基于磁盘当前字节算 `base_hash` 并持久化候选 blob 与 intent；写入用原子交换并在交换后读取被换出的旧字节核对 hash。若与 base 不一致（Obsidian 已保存新内容），立即换回用户字节，Proposal 转 `conflicted`，保留诊断；用户数据不被永久覆盖。
3. 若 Obsidian 在之后用旧缓冲保存覆盖了已写内容，Reconcile 识别为新外部编辑，生成 external Revision 并保留上一 MindSpace Revision；系统显示冲突而非假装一致；不会第二次自动重写。
4. 对未保存/正在输入的 Obsidian 缓冲，MindSpace 无法读取内存状态；通过“外部保存优先 + 只追加 Revision + 禁止高风险自动改写 + conflicted 提示”保证磁盘上不丢用户已保存内容，不尝试以锁或猜测抢占编辑器。
5. 崩溃窗口由持久 intent + 启动对账收敛；不确定情况宁可不写/保留冲突，不能 `Running` 假成功。

### Q：当用户把知识目录移动到其他磁盘后，如何保留 Space 和 Node 的身份？

- Space 身份在 `state.sqlite`（`space_id` 主键）与 Vault 内 `.mindspace/space.json` 定位提示中；`vault_path` 是配置属性，不是身份。
- Node 身份在 frontmatter `mkp_node`（+ `mkp_space`）与 `state.sqlite.nodes` 映射；关系用 `node_id`；不依赖路径 hash。
- 移动后：用户更新 `[mindspace].vault_path`（或操作 UI 重新定位）；Reconcile 扫描新根，按 `mkp_node` 匹配旧节点，更新 `path` 与索引，生成移动/路径变更审计（不新建 Node、不重建 ID）；Revision/Proposal/Source 全部保留；若只是复制到另一磁盘且原 Vault 仍存在，则需显式选择关联同一 Space 还是克隆新 Space，不能凭扫描自动把两处当同一 Space 双写。
- 对比现有 legacy `workspace.rs`：其目录名来自路径/remote hash，移动非 git 路径会变成新目录；MindSpace 不再以路径派生身份，这正是 R0 要求修正的缺口。

## 8. Space 注册与多 Space 本地布局

- `state.sqlite` 含 `spaces` 表（`space_id, tenant_id, name, kind, vault_path, status, policy_id, created_at`）与 `space_workspaces`（Git workspace identity → `space_id`，复用 `git remote org/repo` 归一化或 canonical path，但只作映射键，非物理目录）。
- 一个 Vault 默认对应一个 Space（V1 简化；多 Vault/Space 各自 `vault_path`）；若未来一个 Vault 多 Space，需通过 frontmatter `mkp_space` 分域且禁止同文件多归属；R1 限制为每 Space 一个 Vault 根。
- 本地单用户可创建 personal + project spaces；Relation 跨 Space 需显式 `target_space` 与权限；索引行始终携带 `space_id`，所有查询必须带 space 过滤（或显式跨 Space 授权查询）。
- `leveler-memory` 的 `ScopeLayout`/`scope_key` 以 `space_id` 隔离 Capture/Dream/Lease；不再使用 legacy `global/workspaces/<hash>` 目录做 MindSpace 真源。
