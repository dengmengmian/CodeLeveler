# R2 Interface Readiness

## 1. 结论

`R2_READINESS = READY`（设计/契约就绪；Capture/Dream 参数化实现属于 R2，未在 R1 实施）

R1 没有复制 Capture/Dream 状态机，也没有提前修改其持久行为；R2 可以直接在现有 `leveler-memory` 生命周期之上接入 MindSpace：

```text
Turn settled / Task-Goal end / 3min idle / daily / weekly / restart recovery
  → app 注入单后端路由（legacy_memory | mindspace | disabled）
  → leveler-memory CaptureStore/ConsolidationStore（共享队列/租约/恢复）
  → Capture 输出 → leveler-mindspace Observation/Source
  → Dream 输出 → ProposalDraft（不直接写 Vault）
  → ProposalStore 审批（low_auto policy / user）
  → KnowledgeCommitAuthority 唯一写入 Vault + Revision + index
```

## 2. R2 可复用的 R1 原语（已存在并测试）

| 原语 | 位置 | R2 用法 |
| --- | --- | --- |
| `coordination::{is_process_alive, owner_is_alive, lease_is_active}` | `capabilities/leveler-memory/src/coordination.rs` | Capture/Dream/ScopeLease 存活与过期判定；MindSpace `scope_locks` 复用 |
| `path_safety::{validate_relative_path, ensure_contained, reject_symlink_components, read_regular_nofollow, persist_atomically, sync_parent_dir}` | `capabilities/leveler-memory/src/path_safety.rs` | Vault/state 写入与路径校验 |
| CJK tokenizer + FTS helpers | `leveler-memory::{query_expansion,index}` | Capture/Dream 检索相关 Node/知识投影，无需复制分块/索引代码 |
| `sqlite_journal::{JournalMode}` | 既有模块 | MindSpace state/index 与 Capture DB 同类事务/网络 FS 策略 |
| `chunker::chunk_markdown`, `config::MemoryIndexConfig` | 既有模块 | MindSpace index 直接复用 |
| `MindSpaceState`（state.rs） | `leveler-mindspace/src/state.rs` | Observation/Source/Proposal/Intent/Tombstone/Suppression/Lease |
| `ProposalStore`（proposal.rs） | `leveler-mindspace/src/proposal.rs` | Dream 产出的提案状态机；R2 只需给出 `ProposalDraft` |
| `KnowledgeCommitAuthority`（proposal.rs） | 同上 | Dream/用户/低风险 policy 提交唯一入口 |
| `Vault`/`Exchange`/`BlobStore`/`Reconcile` | mindspace | 提交、崩溃恢复、外部编辑收敛 |

## 3. R2 需要实施的接口（R1 设计，尚未改动）

### 3.1 `CaptureStore` / `ConsolidationStore` 参数化

目标：同一套队列/游标/租约/恢复/幂等实现服务 legacy 与 MindSpace，不复制状态机。

建议最小接口（保持 legacy `open(scope_dir, scope)` 兼容）：

```rust
pub struct ScopeLayout {
    pub state_db: PathBuf,
    pub inbox_dir: PathBuf,
    pub archive_dir: PathBuf,
    pub observation_format: ObservationFormat, // legacy v2 | mkp v1
}

pub struct ScopeDescriptor {
    pub scope_key: String,      // MindSpace: "space:<space_id>"; legacy: existing scope identity
    pub layout: ScopeLayout,
}

impl CaptureStore {
    pub fn open_scoped(descriptor: ScopeDescriptor) -> Result<Self, CaptureError>;
    pub fn enqueue_scope(&self, scope_key: &str, range: CaptureRange) -> Result<CaptureJob, CaptureError>;
}

impl ConsolidationStore {
    pub fn open_scoped(descriptor: ScopeDescriptor) -> Result<Self, ConsolidationError>;
    pub fn claim_scope(...) -> Result<ConsolidationLease, ConsolidationError>; // 复用 coordination
    pub fn commit_plan_as_proposals(lease, ...) -> Result<Vec<ProposalDraft>, ...>;
}
```

契约要点（R2 实现与测试需证明）：
- `scope_key` 作为表维度（或按 DB 隔离）；legacy 默认布局与行为逐字节不变；全部旧测试保持 PASS。
- Capture 观察输出可插拔：legacy v2 frontmatter 不变；MindSpace 使用 `Observation/Source` schema，禁止直接写 Vault 正文。
- Dream 产物在 MindSpace 模式下为 `ProposalDraft`（kind/origin/risk/base_targets/changes/evidence），不调用直接文件写入；提交必须经 `proposal::create_proposal` + `KnowledgeCommitAuthority`。
- 两类 lease（Capture claim / Dream consolidation / MindSpace commit）共享 `coordination` 存活性/代次语义；R2 不应引入第二套锁或第二套恢复状态机。
- 调度触发（Turn/Task/Goal、3 分钟空闲、Daily/Weekly、重启补偿）只决定何时调用同一引擎；不在 R1 提前实现。

### 3.2 Observation/Source 接入

- `StateStore::insert_observation` / `get_observation` / `insert_source` / `get_source` 已存在并校验 ID/枚举/字段上限。
- Capture 产出 → 生成 `Observation`（持久化 `origin` 含 job/ordinal/model/prompt_version，`content_hash` 绑定，`status=pending`）；Dream claim 快照后置 `claimed/proposed/archived/rejected`。
- 证据等级只能由系统按 locator/实际工具回执/测试报告 hash 提升；模型输出不得自升；Capture/Dream 输出经过现有 `sanitize_model_visible` 与 MindSpace `secret` 检查。

### 3.3 Dream → Proposal

- 模型返回结构化 Proposal 草案（非自由文本控制流）；app 校验后构造 `ProposalDraft`：
  - `risk`：默认 `requires_approval`，仅明确低风险规则才 `low_auto`；
  - `base_targets` 必须来自宿主已知 Node/Revision/hash；
  - `evidence_observation_ids/source_ids` 必须是本 Space 已持久化且属于本次 claim 的证据；
  - 路径/类型/关系目标经 model validate 与 `prepare_target` 预检；
  - 写入 `create_proposal` 自动处理 content_hash/suppression/风险初始状态。
- Dream `completed` 不等于 Proposal `applied`；Proposal 可保持 `pending`。
- 拒绝后的 suppression 已由 R1 实现；R2 只需在生成前检查并携带新证据指纹。

### 3.4 后端路由与开关

- R2 新增 `KnowledgeBackendRouter`（app 层，per workspace/session 唯一 `legacy_memory | mindspace | disabled`），禁止双写/重复注入。
- `[mindspace] enabled` 默认 false；显式开启/init 才使用；关闭回滚不影响旧 `~/.leveler/memory`。
- R1 未修改旧 backend 默认、未迁移旧数据；R2 接入时旧库保持只读备份。

## 4. R2 进入条件核对

| 条件 | 状态 |
| --- | --- |
| R1 库/测试/基线/arch 全 PASS | 满足（见 `report.md` 与证据日志） |
| Proposal/Commit/Revision/Forget 确定性 + 并发/崩溃/冲突测试 | 满足（含真实 8 线程 exchange、并发审批、intent 恢复、tombstone 崩溃） |
| 无未解决结构阻塞（YAML/交换/索引版本） | 满足（本地 macOS；其他平台未验证已披露） |
| 未污染 Runtime/Coding Domain，legacy 行为未变 | 满足（arch 规则 + Legacy 回归） |
| 开关/回滚设计 | 默认 disabled，显式 init；未改旧 `/memory`/旧数据 |
| Capture/Dream 参数化接口设计 | 本文档给出；实现与双后端测试属 R2 首项任务（尚未做，不得视为已验证） |

## 5. 未验证 / 不得宣称

- Capture/Dream 在 MindSpace Space 中的真实接入、调度、模型 Proposal 生成、审批并发端到端与真实 Provider 调用均为 `NOT_TESTED`（R2）。
- 多旧后端路由、截断/重试/调度恢复的真实运行验证属 R2。
