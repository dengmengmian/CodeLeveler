# R1 Implementation Plan（可执行）

前置事实：R0 基线全绿（见 `report.md` 与 `evidence/`）。本计划只覆盖 **R1（MindSpace 基础引擎：MKP 存储、Vault 对账、身份/版本/Proposal 契约）**；Capture/Dream 接入与 UI 属 R2/R3，Cloud 属 R5。R0 不授权直接实施 R1，本文件供下一轮执行。

## 0. 阶段划分（总览）

| 阶段 | 目标 | 主要 Gate |
| --- | --- | --- |
| **R1** | 可运行的 MindSpace 基础库：MKP v1 类型/校验、Space 注册表与 state SQLite、Vault 扫描/采纳/外部编辑 Revision、CAS 写入、身份冲突/断链、索引与重建、Tombstone/Forget 基线、CLI 诊断；不接自动 Capture/Dream/Desktop UI | MKP/Storage/Human-AI safety 单元+集成+故障注入；legacy 回归全绿 |
| R2 | 复用 `leveler-memory` Capture/Dream 生命周期：Space-sourced Capture、Dream→Proposal、调度（Turn/Task/Goal/3min/Daily/Weekly/重启补偿）、Commit Authority 完整提交、旧新后端路由 | 真实 Capture/Dream 流程（测试 doubles）；审批并发/崩溃恢复；不破坏 legacy & Coding Agent |
| R3 | TUI `/memory` + Desktop「知识空间」：提案列表/差异/审批/节点浏览/用户编辑；typed protocol/events；非模态提示 | UI 行为/协议/E2E（临时 HOME，真实交互） |
| R4 | 文件/Source 摄取（PDF/DOCX/TXT/图片/外链，哈希/页引用/解析）、图谱查询与检索质量（CJK）、健康检查/维护调度、Review/Agent 工具面 | 搜索召回/附件证据/图谱一致/健康报告 |
| R5 | 云端/多租户契约验证、性能（1k/10k 节点）、切换/回滚与发布验收（外部实验室 release gate） | 全门禁/性能/多设备/发布 NO-GO/GO |

## 1. R1 实施顺序（严格先后，每步可独立验证）

### Step 0 — 冻结基线与架构登记（无功能）

1. 从当前 main 创建 R1 分支/worktree（遵循仓库授权流程；R0 已留 `docs/mindspace-r0` 文档与基线）。
2. 重新记录基线 HEAD/二进制与运行：
   ```sh
   cargo test -p leveler-memory
   cargo test -p leveler-app --test memory_integration
   cargo test -p leveler-app --test memory_disabled_integration
   cargo test -p leveler-app --lib memory
   cargo test -p leveler-tui --lib memory
   cargo test -p leveler-cli --test memory_commands
   cargo test -p leveler-app --test manual_review memory
   ./dev arch
   ```
3. 更新 `.leveler/architecture-boundaries.json`：
   - `package_paths` 增加 `"leveler-mindspace": "capabilities/leveler-mindspace"`；
   - `package_allowlists` 增加 `{"package":"leveler-mindspace","allowed_internal":["leveler-memory"]}`（若实现确实需要 `leveler-core`，先评审后最小添加；默认尽量零 `leveler-core` 依赖，如只用 `blake3/chrono/serde/thiserror/rusqlite` 与 `leveler-memory`）。
4. 同步 `docs/ARCHITECTURE.md` / `docs/ARCHITECTURE.zh-CN.md` 目录归属表（若进入正式主线）。
5. 确认没有任何 `runtime/*` 或 `domains/*` crate 依赖 `leveler-mindspace`。

验收：`./dev arch` PASS；基线命令全 PASS（记录到 evidence）。

### Step 1 — `leveler-memory` 可复用原语抽取（行为不变）

目标：为 R2 准备而不在本轮引入 MindSpace 行为变化；R1 内部先用其路径安全/索引/租约原语。

源码位置与接口：

1. 新增/整理 `capabilities/leveler-memory/src/coordination.rs`（或模块导出）：
   - 从 `consolidation.rs` 抽出 `ScopeLease`/generation 校验/`lease_is_active`/`owner_is_alive`/`is_process_alive`（迁移 `dream_lock.rs::is_process_alive`）；
   - 提供通用 `LeaseClaimRequest`/`validate_lease_tx`/`release_lock` 语义；`consolidation.rs` 改为委托，public 行为不变；
   - 保留 `memory_v2_*`/`consolidation_*` 表兼容迁移。
2. 从 `access_policy.rs`/`scope.rs` 抽出纯函数工具（可 `pub(crate)` 或 `pub` 最小接口）：路径归一化/containment/symlink 校验/原子 temp+fsync 写入；不改变 legacy 路径分类。
3. `index.rs`/`schema.rs`/`query_expansion.rs`：
   - 增加 CJK-aware tokenizer/query builder（ASCII 词 + CJK bigram；保留原 `extract_keywords` 行为给 legacy）；
   - 为 `MemoryIndex` 增加可重建 schema 版本/迁移入口（旧索引无法适配时明确要求重建，不静默错误检索）；
   - 增加 `MemoryIndex` 可配置软路径/过滤能力，或暴露 chunk/检索核心让 MindSpace 复用；禁止复制 chunker/FTS 同步代码。
4. RETIRE：移除无生产调用的 `dream_lock.rs::DreamLock`/marker（保留并迁移 `is_process_alive`）、`observation.rs` 遗留类型（确认无引用后删除，或替换为真实指标）；记录到 ledger。
5. 预留给 R2 的接口设计评审（可先不实现）：`ScopeLayout`（state_db, scope_key, inbox/archive/…) 与 `CaptureStore` 参数化；R1 只写接口草案与测试计划，不在 R1 修改 Capture/Dream 行为（避免 R1 范围膨胀）。

文件：
- `capabilities/leveler-memory/src/{lib.rs, coordination.rs, consolidation.rs, dream_lock.rs, access_policy.rs, index.rs, schema.rs, query_expansion.rs, observation.rs}`
- 测试：`consolidation_tests.rs`, `scope_tests.rs`, `access_policy_tests.rs`, `index.rs` tests（新增 CJK）；保留所有原有断言。

验收：
- 基线所有 legacy 测试全 PASS（257+28+3+38+4+24+2）；
- 新增 lease fencing/并发单测、CJK 分词/检索单测、路径安全单测；
- `./dev arch` PASS；legacy 行为无可见变化。

### Step 2 — 新建 `capabilities/leveler-mindspace` crate 与 MKP v1 模型

新增文件（建议）：

```text
capabilities/leveler-mindspace/
├── Cargo.toml                 # 依赖: leveler-memory(workspace), blake3, chrono, serde, serde_json, thiserror, rusqlite, tempfile, tracing, ulid? (若不用 ulid 则自实现 base32)
├── src/lib.rs
├── src/ids.rs                 # ID 生成/校验（sp/nd/rel/src/rev/obs/prop/op/pol；CSPRNG + 可注入 clock/rng for tests）
├── src/model/{space,node,relation,source,revision,observation,proposal,access_policy}.rs
├── src/markdown/{frontmatter.rs, document.rs, wikilink.rs, render.rs}
├── src/state/{mod.rs, schema.rs, spaces.rs, nodes.rs, relations.rs, sources.rs, revisions.rs, proposals.rs, tombstones.rs, intents.rs, locks.rs}
├── src/vault/{mod.rs, layout.rs, access.rs, exchange.rs, reconcile.rs, watcher.rs}
├── src/revisions/{mod.rs, blob_store.rs}
├── src/proposal/{mod.rs, state_machine.rs, validator.rs, commit.rs}
├── src/index/{mod.rs, schema.rs, lexical.rs, graph.rs, rebuild.rs}
├── src/forget.rs
├── src/health.rs
├── src/config.rs
└── tests/                     # 多文件集成/fault-injection
```

实现要点：

- `ids.rs`：CSPRNG 随机 + 时间前缀 Base32 ULID 风格（若引入 `ulid` crate 需检查 deny.toml/供应链；可自实现 Crockford Base32 少量代码）；格式校验严格。
- `model`：serde 类型 + 校验函数（字段长度、枚举、masked secret 检查调用既有脱敏？R1 可先暴露检测 hook，由 app 提供 sanitize；capability 不依赖 app）。
- `markdown/frontmatter.rs`：解析/序列化 YAML frontmatter。选择依赖时优先已有 workspace 依赖（检查 Cargo.lock 是否已有 `serde_yaml`/`yaml-rust`/`serde_yml` 等；R1 评估最小且维护中的 crate，或实现受限 YAML 子集需足够测试证明兼容；不得破坏用户未知字段——保留原始 YAML mapping 顺序/值）。
  - 必须支持解析 `mkp_*` 与未知字段原样保留；输出时保留未知字段与正文；解析失败不覆盖。
  - `mkp_relations` 解析/校验/序列化；Wikilink 解析（`[[target|alias]]`、`![[embed]]`、标题/块引用可记录但 R1 可只做目标解析）。
- `state`：SQLite schema 与迁移（schema_version=1，允许未来 additive）；表至少：
  - `meta`, `spaces`, `space_workspaces`, `nodes`, `relations`, `sources`, `observations`（R1 可建表/API但暂不接 capture）, `revisions`, `proposals`, `proposal_events/audit`, `tombstones`, `suppressed_fingerprints`, `commit_intents`, `scope_locks`, `schedule_state`, `identity_conflicts`, `parse_errors`, `path_history`, `index_health`；
  - 所有表含 `tenant_id/space_id` 必要维度；状态变化事务 IMMEDIATE；`schema_version`/未知状态 fail closed；
  - 复用 `leveler_memory::sqlite_journal::JournalMode` 打开（路径校验：state path 不得位于 vault 内/网络 FS 警告拒绝写）。
- `revisions/blob_store.rs`：内容寻址 `objects/<blake3[:2]>/<hash>` 或 `objects/<hash>`（规范可分化目录减 inode；文档约定仍称 `revisions/objects`）；`put_if_absent` temp+sync+noclobber；`get` 校验 hash；保留引用计数/可达性查询（forget 清理用）。
- `vault/layout.rs`：配置 vault_path/state_path、忽略表、规范化/containment；默认 7 个目录+首页模板创建只在显式 `init_space` 时进行（不自动碰用户已有目录）。
- `vault/access.rs` + `exchange.rs`：
  - 读取 bounded/regular/no symlink；
  - 平台 CAS exchange 实现（macOS `renameatx_np(RENAME_SWAP)`、Linux `renameat2(RENAME_EXCHANGE)`、Windows `ReplaceFileW`/backup fallback、其他 conservative fallback）；
  - `write_if_base(path, base: Option<Hash>, new_bytes) -> WriteOutcome {Applied{displaced_hash}, Conflict{actual_hash}, AppliedNew}`；
  - 交换后核对 + 换回；intent 持久化在 state（调用方传入 transaction 或协调层）；
  - 必须先定义/单测失败路径（交换失败、换回失败、平台不支持）。
- `vault/reconcile.rs`：
  - 扫描/忽略/上限；full & targeted；与 state 更新同事务边界或两阶段可恢复；
  - adoption（补全 frontmatter 经 CAS 写入；冲突/只读→pending/identity conflict）；
  - external edit Revision 记录（保存旧/新 blob，parent chain）；missing/move/rename/delete_external；
  - 处理 commit intents、parse errors、duplicate IDs、dangling relations、broken links；
  - 不自动应用 pending proposals、不自动修正文/关系。
- `vault/watcher.rs`：可选 OS watcher（如 `notify` crate）→ 合并防抖事件 → 异步触发 reconcile；不可用时仅提供显式/poll 触发（R1 可先实现 poll/手动 + 接口，notify 是否引入按依赖审查；至少测试可注入事件）。
- `proposal/state_machine.rs`：
  - 状态枚举/合法转换表（§5.2 MKP spec）；`submit`/`decide`/`commit` API；
  - storage 实现返回明确错误使非法转换失败；
  - `suppression` 查询/写入；
  - `risk` 分类器（简单明确规则，默认 high 需审批，避免误自动）。
- `proposal/commit.rs`（Commit Authority 基础）：
  - 在 R1 实现单 Node 创建/更新/元数据/状态变更（不含自动 Dream）；多目标变更需顺序 intent + 全量 precheck；至少实现 create/update/status/relation frontmatter 更新；
  - 预检 base hashes；写候选/Revision/intent；exchange；roll-forward；恢复扫描；
  - 所有受管写入都经此路径；提供 `user` actor direct commit 与测试用 `policy` auto approve。
- `index/`：
  - 复用 `leveler-memory` chunker + FTS/index primitives（避免复制）；schema 增加 space 维度的 nodes/relations/wikilinks/chunks_fts（或文档约定具体表）；
  - CJK 分词/查询（与 Step 1 共享 tokenizer）；
  - `rebuild_index(space)` 从 Vault+state 原子替换（临时 DB/文件 + rename 或事务清空重建），支持损坏恢复；
  - graph query（depth/limit/relations/wikilinks/ACL filter）。
- `forget.rs`：复用 tombstone 原则：hash 证据绑定、先写库后删、quarantine、隐私清理 revisions、suppression；R1 实现 Node/Revision 级 forget 与 Observation/Source 表结构（capture 接入 R2）。
- `health.rs`：检查列表（duplicate ID, broken links, parse errors, missing files, hash mismatch, missing blobs, dangling relations, pending_adopt, permissions errors, index state）；输出结构。
- `config.rs`：MindSpaceConfig 默认值（enabled false, vault/state defaults, limits, ignore list, auto policy rules flags）；保持纯值类型，TOML 解析留在 app（沿用 `MemoryConfig` 模式）。

验收（R1 库级）：
- `cargo check -p leveler-mindspace`、`cargo test -p leveler-mindspace`
- 新测试至少覆盖 `acceptance-matrix.md` 中 R1 行（见 §4）。

### Step 3 — CLI / 诊断接入（无 UI、无自动模型）

R1 可在 `products/codeleveler/leveler-cli` 增加实验/诊断子命令（若产品契约允许；也可先只做库测试，CLI 放 R2/R3；最小实现建议）：

```text
leveler mindspace init --vault <path> --state <path> [--name ...] [--kind personal|project]
leveler mindspace status [--json]
leveler mindspace space list
leveler mindspace reconcile
leveler mindspace rebuild-index
leveler mindspace nodes list|show <node_id>
leveler mindspace graph <node_id> [--depth 2]
leveler mindspace health [--json]
leveler mindspace forget <node_id|path> --hash <blake3> --reason privacy
```

- CLI 仅组成本地 MindSpace 服务（不驱动 Agent turn）；路径/权限校验在 capability。
- 默认 `enabled=false` 时 `status` 不创建 Vault/state；`init` 是显式创建操作。必须使用临时 HOME/目录测试，不触碰用户 `~/Documents/MindSpace` 或 `~/.leveler/mindspace`（R0 规则同样适用）。
- 不新增 legacy `/memory` 语义；不把 MindSpace 命令偷塞进现有 `memory show`。

### Step 4 — 文档/架构/边界收口

- 更新 `docs/ARCHITECTURE*.md`（若进入主线）、`.leveler/architecture-boundaries.json`；
- `AGENTS.md`/`docs/MEMORY*` 不声称 MindSpace 已启用；如新增公开文档遵循双语约定；
- 记录内部实现报告到 `docs/dev/`。

### Step 5 — 验证顺序

```sh
# 1. 基线回归（每步重构/最终都跑）
cargo test -p leveler-memory
cargo test -p leveler-app --test memory_integration
cargo test -p leveler-app --test memory_disabled_integration
cargo test -p leveler-app --lib memory
cargo test -p leveler-tui --lib memory
cargo test -p leveler-cli --test memory_commands
cargo test -p leveler-app --test manual_review memory

# 2. MindSpace R1
cargo test -p leveler-mindspace
cargo check -p leveler-mindspace

# 3. 架构门禁
./dev arch
```

若触碰共享 crate，按 `AGENTS.md` 验证策略扩大到受影响 crate；R1 不要求全 workspace clippy/release dogfood（留给 gate/release），但新增 crate 应 `cargo check -p leveler-mindspace` 且无 warning（若项目要求 clippy 则按 `./dev` 约定）。

## 2. R1 接口变更清单（与现有代码的契约）

| 变更 | 类型 | 影响范围 | 兼容策略 |
| --- | --- | --- | --- |
| `.leveler/architecture-boundaries.json` 新增 package/allowlist | 配置 | workspace | 只新增 |
| `leveler-memory::coordination` 抽取 lease/liveness | 新公开/内部模块 | `consolidation.rs` 内部 | legacy 行为不变；旧测试全绿 |
| `is_process_alive` 迁移，`dream_lock` 删除 | 内部 | `consolidation.rs` | 无生产调用；确认后删 |
| `observation.rs` 遗留类型删除 | 内部 | 无引用 | 删前 grep 确认；如需遥测另建真实类型 |
| `leveler-memory::index` CJK tokenizer/schema 版本 | 内部/公开 | legacy index/测试 | 旧 API 行为保留；新 tokenizer 单独函数；schema 版本/重建显式；旧数据重建 |
| 新增 `capabilities/leveler-mindspace` crate | 新 crate | app（R2 才真正依赖） | R1 可不被产品二进制依赖（可选构建/测试），确保 runtime 依赖闭包不含它 |
| CLI `mindspace` 子命令（如做） | 产品 CLI | `leveler-cli` | 新子命令，不改 legacy `memory` 行为/默认 |
| `[mindspace]` 配置解析（如做） | app config | `leveler-app` | 默认 disabled；不改 `[memory]` 默认 Active |

R1 明确**不改**：
- `runtime/*` 的任何代码/依赖；
- CaptureStore/Dream 现有行为（除 Step 1 lease 抽取保持行为等价）；
- TUI/Desktop/协议（R3）；
- Server Mode HTTP API；
- legacy `~/.leveler/memory` 数据/格式/测试期望。

## 3. 测试与验收（R1 最小充分集）

### 3.1 单元测试
- ID 生成/格式/并发唯一/CSPRNG 注入边界；
- frontmatter 解析/序列化：最小/未知字段保留/非法 YAML 失败不覆盖/多值/转义/CRLF；Wikilink 解析 target/alias/embed/断链；
- CAS exchange：成功替换/新建；交换后 displaced_hash 不一致→换回且字节恢复、返回 Conflict；换回失败→错误非成功；平台 fallback 行为；
- Proposal 状态机全合法/非法转换；decision 幂等；content_hash 绑定；suppression；
- Revision blob 内容寻址去重/损坏检测；索引 CJK 检索/分块；
- 路径安全：`..`/绝对/symlink/跨根/Vault 内忽略目录。

### 3.2 集成测试（临时目录/临时 HOME，禁止真实用户数据）
1. **创建一个带原始无 frontmatter Markdown 的 Vault** → Reconcile 采纳：分配 node_id、frontmatter 补全、正文逐字节不变、index 有 chunk、Wikilink 解析。
2. **外部编辑（模拟 Obsidian 写新字节）** → Reconcile 生成 `external_edit` Revision，旧/新 blob 均存在，parent 正确，索引更新；frontmatter node_id 未变则身份不变。
3. **Dream/内部写入与外部写入竞争**（同步屏障控制时序）→ 在 base 读取后外部修改，exchange 检测 displaced hash 不一致 → 用户字节保留、Proposal `conflicted`、无成功 Revision、诊断证据存在。
4. **崩溃恢复**：在各 intent 阶段（prepared/已交换/未交换/第三方 hash）模拟崩溃后重新打开 → roll-forward 或 rollback/conflicted 符合 §2.2，绝不丢用户数据。
5. **Vault 目录迁移**（移动到新绝对路径，更新配置）→ 同 `space_id`/`node_id`/`revision`/relation 完整，路径更新、无新 ID。
6. **重复 node_id**：复制带同一 node_id 的文件 → 冲突报告；不自动改名/合并/覆盖；解决后索引一致。
7. **断链/悬空关系**：删除目标 Node/改 Wikilink/移走附件 → health 报告分类准确；不自动改正文。
8. **外部删除/移动/重命名**：识别并保留历史；rename 保留 node_id；移动+修改多义时不猜。
9. **索引重建**：删除/损坏 `index.sqlite` → 从 Vault+state 重建后节点/关系/FTS 结果一致；重建期间明确未就绪而非空结果。
10. **Forget**：hash 绑定拒绝不匹配；tombstone 先写后删；隐私清理 revision blobs；tombstone 后捕获/采纳/提案/reconcile 不能复活；崩溃窗口恢复。
11. **parse_error/未知版本/非 UTF-8**：文件保留不变，不进入关系投影，健康报告可见。
12. **100 文件增删改移动**：Reconcile/索引/身份无丢失/无重复；性能阈值内完成（记录基线）。
13. **1,000 / 10,000 节点性能**：Reconcile/索引重建/检索/图查询有界时间与内存；分页/上限生效。
14. **多 scope/Space 隔离**：两个 Space 的不同 Vault/state，查询/索引/关系不互串；同 DB 单写者事务不互相破坏数据。
15. **legacy 回归**：全部 legacy 测试 + `./dev arch`（证明未依赖 MindSpace 到 runtime）。

> R1 的“真实 Obsidian 应用”不是自动化必需；用相同文件写入/重命名语义的集成测试与随后手动 Obsidian 验证（记录步骤）覆盖。R1 不宣称真实 Obsidian E2E 已验证，除非实际运行并记录。

R1 完成判定（Exit criteria）：
- 上述测试全部真实执行并 PASS（记录日志与命令）；
- legacy 基线全绿，`./dev arch` PASS；
- `leveler-mindspace` 不被 Runtime/Coding Domain 依赖；
- 关闭/未初始化状态下不创建 Vault/state；
- 已知未验证项（真实 Provider、Desktop UI、多设备同步）明确标记 NOT_TESTED。

## 4. 风险与回滚

| 风险 | 证据需求/缓解 | 回滚/止损 |
| --- | --- | --- |
| `leveler-memory` 抽取改变 legacy 行为 | lease/路径/索引逐函数等价测试；全 legacy 基线 | 单独提交/可 revert 抽取，保留原文件实现；不混入 MindSpace 功能 |
| YAML 解析/未知字段丢失导致用户数据损坏 | 先读不写；未知字段 round-trip 测试；写入经 CAS+Revision；解析失败不写 | 禁止自动重写；恢复从 blob/Vault 备份；功能可整段关闭 |
| CAS exchange 平台差异/交换回滚失败 | 平台测试（macOS/Linux 可用；Windows 标记未验证）与保守 fallback；失败不改用户文件 | 禁用自动提交，退回“只产 Proposal 人工确认”，记录 blocking |
| `leveler-memory` 路径/索引重构影响现有消费者 | 依赖闭包/测试；CJK tokenizer 旧 API 不改行为 | 保留旧 API/旧 schema 路径；索引可重建；feature/代码回退 |
| 依赖新增（YAML/ULID/notify 等）供应链/许可 | `deny.toml`/Cargo.lock 检查；尽量用已有依赖或最小自实现 | 不引入不可接受依赖；功能降级为受限实现或延后 |
| R1 范围膨胀到 Capture/Dream/UI | 严格限制 R1 只做基础库/诊断；R2/R3 另立项 | 计划外改动不提交；拆分任务 |
| 触及真实用户 Vault/state 造成损坏 | 所有开发验证用临时 HOME/目录；不读 `~/Documents/MindSpace` 或 `~/.leveler/mindspace` | 用户未启用/未 init 时不触碰；任何测试数据清理 |

R0 交付文档本身回滚：仅文档与 `.gitignore` allowlist，可 revert commit；不涉及产品行为/安装/数据。

## 5. 进入 R2 的条件（必须全部满足）

1. R1 库/测试/基线/`./dev arch` 全 PASS，且有可审查提交（本地合适时按授权集成 main）；
2. Proposal 状态机、Commit Authority、Revision、Forget 的确定性测试（含并发/崩溃/冲突）通过；
3. `CaptureStore`/`ConsolidationStore` 参数化接口设计已基于 R1 真实代码完成并评审（未实施也需通过接口测试/原型证明不会复制 lease 状态机）；
4. 无未解决的结构性阻塞（例如 YAML/Parser/平台 CAS 无法实现且无 fallback）；
5. 确认 R1 没有把 MindSpace 依赖带入 Runtime/Coding Domain，且 legacy 行为未变化；
6. 明确 R2 隔离特性开关与回滚路径（`[mindspace].enabled=false` 行为、legacy 路由），并有数据安全评审。

## 6. R2 入口任务清单（供下一轮衔接，不在 R1 执行）

1. 将 `leveler-memory::CaptureStore` 参数化为 `(state_db, scope_key, observation_layout)`；改造 `ConsolidationStore` 使用 `coordination` 抽取物；
2. `leveler-mindspace` Observation schema/存储接入 CaptureStore；Capture 输出→Observation；
3. Dream model 调用（app 层）→ Proposal 草案（validator/risk）；
4. 调度器/持久 `schedule_state`：Turn/Task/Goal/3min/Daily/Weekly/重启补偿；
5. `KnowledgeBackendRouter` 接入 app（注入/工具/Capture 唯一路由）；配置 `[mindspace] enabled`；
6. 旧系统保持只读；新系统正式验收前旧后端仍默认；
7. 完整故障注入：Dream lease 过期/进程死亡/并发窗口/不重放未知外部副作用/提案审查冲突/拒绝抑制；
8. R3 的 typed protocol 与 UI 需要的只读投影接口预留。
