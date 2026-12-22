# MindSpace R0 审计与架构定稿报告

## 1. 最终结论

**R0 审计与架构定稿已完成并 CLOSED。**

```text
R0_ARCHITECTURE_CLOSURE = PASS
EXISTING_MEMORY_BASELINE = PASS
MKP_V1_SPEC = READY
R1_IMPLEMENTATION_READINESS = READY
OVERALL_R0 = CLOSED
```

- R0 完成了对真实 CodeLeveler 源码的 Memory Engine 审计、复用/耦合台账、MindSpace 架构 ADR、MKP V1 协议、存储一致性、产品接入、云扩展契约、R1 实施计划与 R1–R5 验收矩阵。
- **R0 不包含 MindSpace 产品实现**；`CLOSED` 不代表能力已实现或通过产品验收。R1 开发未获本轮授权且未开始。
- 未迁移任何旧记忆，未修改 `~/.leveler/memory/`，未替换安装二进制，未 Push/Tag/Release。

## 2. 真实工程身份

| 项 | 值 |
| --- | --- |
| 仓库路径 | `/Users/mengmian/Develop/app/CodeLeveler`（`/Users/mengmian/Develop/app/codeleveler` 解析到同一仓库） |
| Git Remote | `origin https://github.com/dengmengmian/CodeLeveler.git` |
| 基线分支 | `main` |
| 基线 HEAD | `c78171b74cdbe4b3860285ee9cf25080f61e2991` |
| 基线 Tree | `66989b25cfe3bbb15a6594ef8754ec12d38bca81` |
| 起始工作区 | clean |
| 其他 Worktree | `/private/tmp/cl-r2-before`、`/private/tmp/cl-r2-clean`（detached，prunable；未触碰） |
| 已安装二进制 | `/opt/homebrew/bin/leveler` → Cellar/1.0.24 下二进制；`--version` 报 `1.0.30 (c78171b74cdb)`，与 HEAD 一致；R0 未替换 |
| R0 文档工作区 | 独立 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r0`，分支 `docs/mindspace-r0`（基于上述 HEAD） |
| 证据目录 | `docs/dev/mindspace-r0/evidence/`（本 worktree） |

## 3. 现有 Memory Engine 审计结论（摘要）

完整内容见 [current-memory-audit.md](current-memory-audit.md) 与 [reuse-and-coupling-ledger.md](reuse-and-coupling-ledger.md)。

### 3.1 可复用（REUSE / 抽取为共享原语）
- 持久 Capture 队列/游标/5 分钟租约/attempt 终态/孤儿文件采纳与隔离/幂等 commit/revision fence（`capture_store.rs`，生产核心状态机）。
- Dream `consolidation_lock` 的 owner/generation/expiry + PID 存活校验、claim 快照、确定性 operation id、持久 plan hash、崩溃 `resume_planned`/`reconcile`、幂等 archive（`consolidation.rs`，需抽取 lease/operation journal 以复用到 MindSpace Proposal 流程）。
- 词法分块（`chunker.rs`）、FTS5 schema/事务同步（`index.rs`）、SQLite journal 模式选择（`sqlite_journal.rs`）、Transcript 压缩（`capture_transcript.rs`）、Capture 准入区间规划（`capture_eligibility.rs`）。
- Tombstone 先写→unlink、hash 证据绑定、quarantine、活跃 lease 保护与 GC（`maintenance.rs`）。
- 路径 containment/symlink 拒绝/原子写/读快照/manifest 回滚（`access_policy.rs`）作为安全原语基础。
- 产品侧：prompt 按 turn 字节稳定的注入机制、typed client command/event 投影、TUI/Desktop/CLI 不直接打开存储、Desktop action tracker 的 unknown 规则、workspace git remote 身份归一化。
- `MemoryStorage::for_namespace` 的稳定命名空间哈希隔离语义（当前仅测试消费，保留为可复用能力）。

### 3.2 必须重构/新建/清理
- **REFACTOR/EXTRACT**：`CaptureStore`/`ConsolidationStore` 的目录与 topic 布局硬编码 → `ScopeLayout`/`scope_key` 与共享 lease/operation journal；索引增加 CJK 分词与真实检索接入；缓存/容忍边界。
- **NEW**：`capabilities/leveler-mindspace`（MKP、Vault/Reconcile/Watch、Node/Relation/Source/Revision/Proposal、Commit Authority、Graph、ACL）；app 侧 MindSpace runtime/路由/调度；typed protocol 与 TUI/Desktop「知识空间」；CLI `mindspace`。
- **RETIRE**：`dream_lock.rs` 的文件互斥（无生产调用，唯一有效部分是 `is_process_alive` 需迁移）；`observation.rs` 遗留向量/混合遥测类型（无生产者）。
- **需修的真实缺口**：FTS 索引无生产查询方且中文 FTS5 实际不可用（实测 `'订单结算规则'` 被当作单 token，`MATCH '订单'` 为空）；无外部编辑器保护/文件监听/对账（快照非原子且仅进程内）；无版本历史/审批/可携带稳定 ID/附件；Dream 直接改 topic 无审批；无每日/每周/空闲 3 分钟调度与进程关闭补偿；多空间/租户/ACL 前缀缺失。

## 4. 推荐架构（摘要）

**方案 B**：`capabilities/leveler-memory`（共享通用 Memory 执行引擎，抽取参数化）+ `capabilities/leveler-mindspace`（新增知识管理能力）+ `leveler-app` 组合根。详见 [architecture-adr.md](architecture-adr.md)。

```text
Desktop / TUI / CLI / Server
          │ typed protocol
   leveler-app（唯一后端路由 + worker/调度/投影）
     ├── leveler-mindspace（NEW：MKP/Proposal/Commit Authority/Vault/Graph/ACL）
     │         └── 复用 leveler-memory 原语
     ├── leveler-memory（Capture/Dream 生命周期/Lease/Index/AccessPolicy/Maintenance）
     ├── leveler-tools（窄访问策略接口；模型不得直写 Vault）
     └── leveler-agent（仅复用 prompt segment 机制，无 MindSpace 依赖）
Runtime 核心 / Coding Domain 不依赖 MindSpace。
```

核心唯一权威：Capture 调度（共享引擎）、Dream 生命周期（共享 lease/operation journal）、Proposal 状态机（`leveler-mindspace`）、知识提交（`KnowledgeCommitAuthority`）、正式知识内容（Vault Markdown+附件）、身份/版本/审批/遗忘（`state.sqlite`+`revisions/`）、索引（可重建 `index.sqlite`）、类型化关系（frontmatter `mkp_relations`）、Wikilink（正文派生）。

## 5. MKP V1 核心协议（摘要）

详见 [mkp-v1-spec.md](mkp-v1-spec.md)。

- 稳定 ID：`sp_ / nd_ / rel_ / src_ / rev_ / obs_ / prop_ / op_ / pol_` + Crockford Base32 ULID（CSPRNG 随机），不源自路径/文件名。
- 对象：Space、Node、Relation（`related_to/belongs_to/depends_on/supports/contradicts/supersedes/derived_from/applies_to`）、Source（`claimed/observed/verified/unknown` 证据等级）、Revision（只追加内容寻址、汇总 diff、Author/Reason/Source）、Observation、Proposal、AccessPolicy。
- Markdown：最小 YAML frontmatter；用户可完全不写，系统经安全采纳补全；未知字段保留；关系在 `mkp_relations`（稳定目标 ID），Wikilink 只在正文且单向派生，不双向同步。
- Proposal 状态：`pending / approved / applied / rejected / deferred / superseded / conflicted`（`applied` 区分为成功效果终态）；批准绑定内容 hash；提交前 CAS；拒绝指纹抑制；重启恢复；幂等。
- 已提供任务要求的 7 类完整 Markdown/JSON 示例（项目主页、技术知识、ADR、领域、PDF 证据、替代演化、待确认 Proposal）。

## 6. 存储一致性与 Human-AI 安全（摘要）

详见 [storage-consistency.md](storage-consistency.md)。

- 真源分离：Vault（`~/Documents/MindSpace`，可移植）vs `~/.leveler/mindspace/{state.sqlite,index.sqlite,revisions/}`；禁止活动 SQLite 放入同步目录或嵌套在 Vault。
- 并发写入采用 **持久化 base hash + intent + 原子交换（macOS rename swap / Linux RENAME_EXCHANGE / Windows ReplaceFile backup）+ 交换后核对被换出字节**：若外部编辑器已写入更新内容，立即换回用户字节并把 Proposal 标 `conflicted`，不覆盖；崩溃按 intent 与文件实际 hash 收敛。不使用文件 advisory lock 冒充安全。
- 人工编辑：OS watcher 防抖 + 周期/启动/手动 Reconcile；外部修改成为 `external_edit` Revision；采纳缺失时间隙、解析失败/未知版本不覆盖；重复 Node ID 不自动合并/改写；删除/移动/重命名按 node_id/内容安全匹配；断链/悬空关系健康报告。
- Vault 换盘：`space_id`/`node_id` 存于 state 与 frontmatter，`vault_path` 只是配置；更新路径后 Reconcile 保持全部身份与版本。
- Forget：hash 绑定、tombstone 先写、quarantine、隐私清理版本对象、内容指纹抑制自动复活；区分归档与遗忘。

## 7. 产品接入与旧记忆处置（摘要）

详见 [codeleveler-integration.md](codeleveler-integration.md)。

- Session 启动：按 workspace/session 唯一路由 `legacy_memory | mindspace | disabled`；MindSpace 只注入有界 `KnowledgeBrief`（默认约 8KiB/≤64 条，最大 16KiB；turn 内字节稳定），不注入整个 Vault；模型通过只读检索/节点/图工具按需查询，写入只能生成 Proposal（file tools 禁止直写受管 Vault）；Review 保留只读、历史上下文、非当前证据语义。
- 调度（产品契约）：Turn 结束异步 Capture；Task/Goal 结束或约 3 分钟空闲增量 Dream；每日增量维护；每周健康检查；进程关闭不假设后台执行，重启按持久游标补偿；不打断运行 Turn/Goal，不弹模态。
- 审批：用户亲自编辑无需审批（直接记录 user Revision）；低风险明确操作自动 policy 通过；改用户判断/重要 ADR/合并拆分删除/敏感共享生成 pending；拒绝后抑制重复生成。TUI `/memory` 与 Desktop「知识空间」共享同一 runtime 状态机 + typed protocol（新增 `QueryMindspace/ListMindspaceProposals/ReadMindspaceProposal/DecideMindspaceProposal/BrowseMindspace/ReadMindspaceNode/UpdateMindspaceNode/CreateMindspaceNote/QueryMindspaceGraph/RunMindspaceMaintenance/QueryMindspaceHealth`），复用现有 envelope/session/query_id/事件泵、本地桥 allowlist 与 action unknown 规则；不建立客户端独立审批状态机。
- 旧记忆：Clean Start，不迁移、不导入；旧系统在 MindSpace 验收前保持运行；按 workspace 切换时只启用一个后端，禁止双写/重复注入；旧 `~/.leveler/memory/` 永不改写并作只读备份；关闭 MindSpace/路由回 legacy 即回滚，旧数据无损（切换窗口内仅在 MindSpace 产生的新内容不自动回流，如实告知）。
- Server Mode 现有 HTTP/SSE 不暴露 Memory 管理面，R1 不偷加；保留启动恢复钩子模式。

## 8. 验证结果

本次真实执行（工作目录 `/Users/mengmian/Develop/app/CodeLeveler`，基线 HEAD 见 §2）：

| 检查 | 结果 | 证据 |
| --- | --- | --- |
| `cargo test -p leveler-memory` | PASS（256 lib + 1 namespace；0 failed） | `evidence/cargo-test-leveler-memory.log` |
| `cargo test -p leveler-app --test memory_integration` | PASS（28/28） | `evidence/cargo-test-memory-integration.log` |
| `cargo test -p leveler-app --test memory_disabled_integration` | PASS（3/3） | `evidence/cargo-test-memory-disabled.log` |
| `cargo test -p leveler-app --lib memory` | PASS（24，0 failed；758 filtered） | `evidence/cargo-test-app-lib-memory.log` |
| `cargo test -p leveler-tui --lib memory` | PASS（38，0 failed；1957 filtered） | `evidence/cargo-test-tui-memory.log` |
| `cargo test -p leveler-cli --test memory_commands` | PASS（4/4） | `evidence/cargo-test-cli-memory.log` |
| `cargo test -p leveler-app --test manual_review memory` | PASS（2/2；48 filtered） | `evidence/cargo-test-manual-review-memory.log` |
| `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | PASS（6/6） | `evidence/desktop-memory-action-test.log` |
| `./dev arch` | PASS（49 packages，62 rules，0 ratchet） | `evidence/dev-arch.log` |
| FTS5 中文分词探针 | 实测：连续中文整段为单 token；子串 MATCH 无结果（本地 Python sqlite 3.53.4，默认 FTS5 tokenizer；与源码默认用法一致） | `evidence/fts5-cjk-probe.log` |

汇总：**362 项本地确定性测试 PASS，0 失败**；`./dev arch` PASS。

明确未验证（NOT_TESTED）：真实 Provider 端到端记忆召回/生成（R0 未发起真实模型请求）、Desktop 真实 UI dogfood、Windows/Linux 跨平台、外部实验室 release gate、全 workspace 测试/全量 clippy。测试使用临时目录与 test doubles，未读取/修改真实用户 Memory 数据。现有仓库记忆提示本机 localhost proxy 可能影响 Provider 测试；本轮这些 memory 测试未触及该问题（均 PASS）。

## 9. 风险与未解决问题

1. **R1 重构风险**：`CaptureStore`/`ConsolidationStore` 共享原语抽取必须保持 legacy 行为；需在每步跑完基线测试（已冻结清单）。
2. **YAML 兼容**：frontmatter 解析/保留未知字段需要严格往返测试；不建议自造不完整 YAML 解析器；引入依赖需过仓库 `deny.toml`/供应链检查（R1 评估）。
3. **平台 CAS**：macOS/Linux 有原子交换原语，Windows 需 `ReplaceFileW`/backup 策略实现且本机无法验证 Windows；无法保证时禁止自动覆盖，降级为只生成 Proposal/人工确认，并标记未验证。
4. **Obsidian 真实行为**：R0 设计基于文件写入/保存语义；真实 Obsidian 的原子保存、插件修改 frontmatter、移动/重命名行为仍需 R4 手动/真实环境验证。
5. **CJK 检索**：当前 FTS 中文不可用已用探针证实；R1/R4 的双语分词方案需质量评估（bigram 召回精度、索引膨胀）与真实查询测试。
6. **Proposal/审批语义**：低风险自动批准规则需要产品/用户确认边界；本 R0 已给出保守默认（不确定即需审批），但实际误报/漏报率未验证。
7. **性能**：1k/10k 节点、索引重建、Reconcile 全量扫描仅在计划中给出测试要求，尚无实测数据。
8. **云端与多设备**：仅为契约设计；多 Worker fencing、对象存储 CAS、同步冲突与遗忘传播未经实例验证，不能据此宣称生产就绪。
9. **旧系统缺口**：全局 `/remember` 观察不被 legacy Dream 整合、FTS 未接入生产查询、`MemoryStorage::for_namespace` 无生产消费者等 legacy 问题已记录，R0 不顺手修改（属于范围外）。
10. **基线环境性风险**：未运行真实 Provider/全 workspace/Windows，后续 release gate 需要补足真实配置证据。

## 10. R1 具体实施顺序（可直接交给下一轮）

详见 [r1-implementation-plan.md](r1-implementation-plan.md)。摘要：

1. **Step 0 基线/边界**：重跑并记录基线；在 `.leveler/architecture-boundaries.json` 注册 `leveler-mindspace`（allowed_internal 最小化 `leveler-memory`，必要时 `leveler-core`）；同步架构文档；确认 Runtime/Domain 不依赖。
2. **Step 1 `leveler-memory` 抽取（行为不变）**：`coordination`（lease/generation/liveness/is_process_alive 迁移）、路径安全/原子写 helper、索引 CJK tokenizer/schema 迁移接口；RETIRE 无生产调用的 `dream_lock` 文件锁与 `observation` 遗留类型；legacy 全回归。
3. **Step 2 新建 `leveler-mindspace`**：ID/模型/Markdown frontmatter+Wikilink、state SQLite schema/迁移、Space 注册、revision blob store、Vault layout/access/CAS exchange/intent、Reconcile/Watch、Proposal 状态机/validator/Commit Authority（R1 仅基础 create/update/status/relation + 用户直接提交）、索引（共享 chunker/FTS + CJK + graph/rebuild）、Forget/tombstone、Health、Config。
4. **Step 3 CLI 诊断**（可选但推荐最小）：`leveler mindspace init/status/reconcile/rebuild-index/nodes/graph/health/forget`；仅显式 init 才创建目录；默认 disabled 不触碰真实目录。
5. **Step 4 文档/边界收口**；**Step 5 验证**：R1 测试（含 R1-01..R1-20）、legacy 全基线、`./dev arch`。
6. **进入 R2 条件**：R1 全绿 + Proposal/Commit/Forget 并发/崩溃证据 + Capture/Consolidation 参数化接口评审通过 + 无未解决结构阻塞 + 开关/回滚明确 + 证明未污染 Runtime/Coding Domain。R2 再接 Capture/Dream 复用、调度、后端路由与真实模型 Proposal 流。

## 11. Git 集成与清理结果

- R0 交付文件：`docs/dev/mindspace-r0/` 下全部文档与 `evidence/`；以及为允许提交该内部目录而添加的最小 `.gitignore` allowlist 条目（若未加入，文档无法进入版本控制）。**未修改任何产品源码、配置、锁文件、用户数据。**
- 本轮创建的独立 Worktree：`/Users/mengmian/Develop/app/CodeLeveler-mindspace-r0`，分支 `docs/mindspace-r0`，基线为 `main@c78171b7`。
- 提交与主线集成：本地设计提交后，若 `main` 仍停留在 `c78171b7` 且无并行改动，则 fast-forward 到本地 `main`；不 push/tag/release；清理本轮临时 Worktree（保留分支记录与全部证据）。最终哈希与 fast-forward 结果以执行收尾记录及 `git log` 为准。
- 未清理其他专项文件或 Worktree；未改动 `/private/tmp/cl-r2-*`（仅 prunable 记录）。

## 12. 三个问题的回答

**Q1：是否可以在现有 leveler-memory 基础上安全升级，而不重新实现一套 Memory Runtime？**

是（设计可行性，R0 未实施）。现有 `leveler-memory` 的持久 Capture 队列/游标/租约/恢复/幂等提交、`consolidation_lock` 租约世代与持久计划恢复、tombstone/GC、SQLite journal 策略与索引分块都经过 362 项本地测试验证，且 crate 本身无内部依赖。推荐通过方案 B 升级：保留并参数化抽取这些原语（统一 Capture 调度与 Dream 生命周期实现），在其上新增 `leveler-mindspace` 承载知识域；不复制 Runtime/队列/锁状态机。需要把目录布局与 topic 计划硬编码重构为可配置布局/操作日志，并修正 FTS/中文检索与死代码；这些属于受控改造，不是重写。真正风险在共享状态机抽取与 legacy 回归，已用基线测试网和分步计划控制，但 R1 实施后仍需以实际测试证明。

**Q2：R1 实现后，用户能否在 Obsidian 中直接编辑 MindSpace，而 CodeLeveler 安全地读取、索引和维护同一份知识？**

按设计可以，但需区分“R1 后”的实际范围与非验证项。R1 规划交付 Vault 对账、外部编辑 Revision、重复 ID/断链检测、CAS exchange 防覆盖与索引重建，因此从协议与引擎层支持 Obsidian 直接编辑并被安全读取/索引/维护。然而：真实 Obsidian 客户端的原子保存、插件改写行为需要实际手动/E2E 验证（R0 未运行）；R1 只做基础能力，自动 Dream/审批/调度在 R2、UI 在 R3、附件与健康维护在 R4。在 R2–R4 完成并经过真实环境验收前，不宣称完整产品体验已验收。

**Q3：当前架构是否已经为未来 CodeLeveler Desktop「知识空间」以及云端多用户服务保留正确的扩展边界？**

是（架构/契约层面；云端实现未验证）。MKP 对象从 V1 起含 `tenant_id/principal_id/space_id/owner_id/project_id` 与 AccessPolicy；Space 是隔离单位且身份不依赖路径；Vault/对象存储、MetadataStore（SQLite→PostgreSQL）、SearchIndex、CommitLease（本地锁→带 fencing 的分布式租约）、Scheduler/ModelGateway 都有适配器边界与单写者/幂等/CAS 契约；跨 Space 发布、权限撤销、导出、删除/遗忘传播与多设备冲突均有明确设计。R1 明确不引入云依赖、不把本地 SQLite 锁当分布式锁；R2–R5 分阶段验证。上述云端与多设备能力未经真实实现/负载/故障注入验证，仅为可实施契约，不得视为已通过生产验收。
