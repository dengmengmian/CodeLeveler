# MindSpace Knowledge Protocol V1（MKP V1）规范

- 状态：**Draft-final for R0（READY for R1 implementation）**
- 协议版本：`mkp_version = 1`
- 规范范围：数据对象、身份、关系、来源、修订、观察、提案、访问策略、Markdown/前端元数据契约、状态机、幂等/冲突/恢复语义。
- 非范围：模型提示词、检索排序算法、UI 呈现、云 API 传输协议。

## 1. 术语与设计原则

| 术语 | 定义 |
| --- | --- |
| Space | 知识与权限的隔离单位；个人/项目/组织空间均是其 `kind` |
| Vault | Space 面向人类的文件根（默认 `~/Documents/MindSpace`）；保存 Markdown、PDF、图片、附件 |
| State | `~/.leveler/mindspace/state.sqlite` 与 `revisions/`；保存身份、提案、版本、租约、审计、遗忘 |
| Node | 一份正式知识对象；V1 一个 Node 对应 Vault 中一个 Markdown 文件（可携带附件） |
| Relation | 两个 Node 之间带类型、方向、来源与状态的语义关系 |
| Source | 证据或出处记录（会话、工具回执、提交、测试报告、PDF 页、图片、链接等） |
| Revision | Node 内容的一次不可变版本 |
| Observation | Capture 产生的原始观察项，尚未成为正式知识 |
| Proposal | 对正式知识（Node/Relation/Source 关联）的变更提议，受审批状态机约束 |
| AccessPolicy | Space/资源级权限与共享边界 |
| Attachment / Resource | Vault 中托管的非 Markdown 文件（PDF、图片等）或外链引用 |

原则：

1. **Vault 可脱离系统阅读**：Markdown + 标准 frontmatter 携带最小身份；索引可重建；状态库承担不可重建事实。
2. **身份 ≠ 路径**：路径是定位符；ID 稳定且不来自文件名/目录。
3. **人类可省略协议**：不写 YAML 的 Markdown 也能被系统采用并补全最小身份。
4. **一个事实一个权威**：类型化关系由 frontmatter 拥有；Wikilink 由正文拥有；索引只做投影；Proposal 状态机唯一。
5. **证据分层**：模型陈述是 `claimed`，工具/测试/提交是 `observed/verified`；不把声称当证明。
6. **受控自动整理**：自动操作默认不修改用户判断与关键决策；变更可追溯、可拒绝、可回滚（以新 Revision 表达）。

## 2. 身份与 ID 规范

### 2.1 前缀与格式

| 对象 | 前缀 | 格式 |
| --- | --- | --- |
| Space | `sp_` | `sp_` + 26 位 Crockford Base32 ULID（48-bit 毫秒时间 + 80-bit CSPRNG 随机） |
| Node | `nd_` | 同上 |
| Relation | `rel_` | `rel_` + 26 |
| Source | `src_` | `src_` + 26 |
| Revision | `rev_` | `rev_` + 26 |
| Observation | `obs_` | `obs_` + 26 |
| Proposal | `prop_` | `prop_` + 26 |
| Operation | `op_` | `op_` + 26（或现有引擎确定性 hash 结果，加前缀） |
| AccessPolicy | `pol_` | `pol_` + 26 |
| Attachment | `att_` | `att_` + 26（或直接用内容 hash + 路径） |

规则：

- ID 必须由 CSPRNG 生成随机段；禁止仅用递增整数、路径、文件名、Git remote、电话/邮箱等可推断信息。
- ID 在创建后永久不变；Node 移动/重命名不改 `node_id`。
- ID 全局唯一（跨 Space 亦不发生碰撞；Space 仍以 `space_id` 校验归属）。
- 外部系统可用 `external_ids`（如 Obsidian 路径、Git commit、URL）作查找提示，但不得替代主 ID。
- 持久化/线协议中 ID 一律小写字符串；未知前缀拒绝（fail closed）。

### 2.2 时间与版本域

- 所有时间戳为 UTC RFC 3339（秒或毫秒精度）；排序在同对象内用 `created_at` + ID 单调性；不依赖本机时钟做租约唯一判据（租约用 Unix 秒，与现有 engine 一致）。
- Vault 文件中的 `updated_at` 是展示/索引提示，不是并发判据；并发以 `content_hash` + `revision_id` + `parent_revision_id` 为准。

## 3. 核心对象

所有对象公共字段（ACL/多租户预留）：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| tenant_id | string | 是 | 本地默认 `local`；云端租户 ID |
| principal_id | string | 是 | 操作主体 ID（本地默认 OS 用户 principal） |
| space_id | string | 是 | 所属 Space ID |
| owner_id | string | 否 | 资源所有者/创建者（云端必填；Space 归属可能组织所有） |
| project_id | string | 否 | 项目关联提示（项目 Space 或项目 Node） |
| schema_version | u32 | 是 | 对象 schema 版本，V1 = 1 |

### 3.1 Space

```json
{
  "schema_version": 1,
  "space_id": "sp_01J8Z0M8X2Y9M3R5T7V9W1Y3Z5",
  "tenant_id": "local",
  "principal_id": "usr_local",
  "owner_id": "usr_local",
  "project_id": null,
  "name": "CodeLeveler",
  "kind": "project",
  "vault_path": "/Users/me/Documents/MindSpace",
  "status": "active",
  "default_policy_id": "pol_01J8Z0M8...",
  "created_at": "2026-12-22T03:00:00Z",
  "updated_at": "2026-12-22T03:00:00Z"
}
```

- `space_id` 稳定；`vault_path` 是可迁移配置，不是身份。移动 Vault 后更新 `vault_path` 并 Reconcile，`space_id` 与全部 Node ID 不变。
- `kind`: `personal | project | organization`；V1 默认创建 `personal`（用户默认）与 `project`（映射到 Git workspace 身份）。组织 Space 节点可被云端扩展使用。
- Space 记录只存在于 `state.sqlite`（权威）；Vault 内可有只读辅助文件 `.mindspace/space.json`（定位提示，非授权/非唯一真源；丢失可重建）。

### 3.2 Node

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| node_id | string | 稳定身份 |
| space_id | string | 归属 Space |
| type | string | 开放类型：`note`(默认) / `project` / `area` / `knowledge` / `adr` / `resource` / `inbox`… 用户可扩展 |
| title | string | 标题；缺省取 H1 或文件名 |
| status | enum | `active` / `draft` / `archived` / `superseded` / `deleted` |
| path | string | Vault 相对路径（`/` 分隔，`.md`）；可变 |
| content_hash | string | 当前文件字节 BLAKE3 hex（64） |
| current_revision_id | string | 当前 Revision；初始采用时创建 |
| created_at / updated_at | string | RFC3339 |
| valid_from / valid_until | string? | 知识有效时间窗（可选） |
| trust | enum | `user_authored` / `evidence_backed` / `claimed` / `disputed` / `unknown` |
| source_ids | array\<src_> | 关联来源 |
| tags / aliases | array\<string> | 可检索 |
| memberships | array\<string> | 用户目录/空间归类提示（非关系真源，可从路径派生） |

生命周期：

- `active`：可检索、可注入、可作为关系目标。
- `draft`：用户标注草稿，可检索但默认降低注入权重。
- `archived`：不再活跃，保留历史/可查；默认不注入。
- `superseded`：被更新决策替代（通常带 `supersedes` 关系与 `superseded_by_node_id`）；保留可读。
- `deleted`：外删/遗忘后的逻辑状态；真正内容删除见 Forget（tombstone）。

Node 不是文件路径的别名：路径变化只更新 `path` 与审计，`node_id`、Revision、关系不断裂。禁止把内容 hash、路径或文件名当成 Node 永久 ID。

### 3.3 Relation

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| relation_id | string | 稳定 ID |
| space_id | string | 来源 Node 所属 Space |
| from_node_id | string | 关系拥有者（写入其 frontmatter） |
| to_node_id | string | 目标 Node ID |
| target_space_id | string? | 目标在其它 Space 时必填；同 Space 省略 |
| type | enum | 最小集合见下 |
| status | enum | `active` / `proposed` / `rejected` / `superseded` / `deleted` |
| sources | array\<src_> | 证据来源（可选但建议） |
| created_at / updated_at | string | RFC3339 |
| valid_from / valid_until | string? | 关系有效期 |
| confidence | `claimed|observed|verified|unknown`? | 证据/可信标注（不伪造） |

最小关系类型与语义方向（`from → to`）：

| type | 含义 | 反向展示（派生标签，不落盘） |
| --- | --- | --- |
| `related_to` | 相关（对称，存储单边，查询返回两条遍历边） | `related_to` |
| `belongs_to` | 属于（项目→领域/组织；节点→主题） | `has_member` |
| `depends_on` | 依赖 | `required_by` |
| `supports` | 支持/佐证 | `supported_by` |
| `contradicts` | 矛盾/冲突 | `contradicted_by` |
| `supersedes` | 替代/更新 | `superseded_by` |
| `derived_from` | 派生自 | `derived_into` |
| `applies_to` | 适用于 | `applied_by` |

规则：

- 方向语义由 `from` 拥有，存储边只存一次；`related_to` 在查询层按无向处理，不写两条记录。
- 反向标签仅 UI 查询派生；不在文件中生成反向关系，避免双写。
- 删除/遗忘 Node：该 Node 拥有的关系随其删除（进入 Revision）；指向它的外部关系保留 `to_node_id` 并标记为 `dangling` 投影（不自动删除/改写目标），健康检查报告；目标同 Space 跨权限查询被 ACL 过滤。
- 跨 Space 关系：必须显式 `target_space_id`，创建/更新时校验调用者对两端均有 `read` 权限；查询只返回调用者可见目标。跨 Space 引用不复制 Node 真源。
- 关系状态变更通过 Proposal 或用户直接编辑（Revision 记录）完成；派生索引中 `proposed/rejected/deleted` 不作为 active 边展示。

### 3.4 Source

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| source_id | string | 稳定 ID |
| space_id | string | 归属 Space |
| kind | enum | `agent_session_turn` / `user_note` / `git_commit` / `tool_receipt` / `test_report` / `pdf_page` / `image` / `document` / `external_url` / `manual` |
| locator | object | 类型化定位（见下） |
| content_hash | string? | 被引用原件/摘录的 BLAKE3（可验证时必填） |
| artifact_ref | string? | Vault 内附件路径或对象存储 key（PDF/图片/文档） |
| captured_at | string | 采集时间 |
| evidence_level | enum | `claimed` / `observed` / `verified` / `unknown` |
| verification_note | string? | 证据说明（例如 “测试报告显示 exit 0”） |
| status | enum | `active` / `superseded` / `forgotten` |

定位示例：

```json
{"kind":"agent_session_turn","session_id":"...","from_turn":12,"through_turn":14,"job_id":"cap_...","transcript_hash":"..."}
{"kind":"git_commit","repository":"github.com/org/repo","commit":"abc123...","path":"src/lib.rs"}
{"kind":"tool_receipt","tool_call_id":"...","session_id":"...","exit_code":0,"output_hash":"..."}
{"kind":"test_report","command":"cargo test -p leveler-memory","exit_code":0,"log_hash":"..."}
{"kind":"pdf_page","artifact":"04-资料/paper.pdf","page":3,"content_hash":"..."}
{"kind":"image","artifact":"04-资料/diagram.png","content_hash":"..."}
{"kind":"external_url","url":"https://...","fetched_at":"...","content_hash":"..."}
```

关键约束：

- **声称 ≠ 证据**：`agent_session_turn` 中模型说的话默认 `claimed`；工具执行成功且有输出 hash 为 `observed`；Git commit 对象存在且指向内容为 `observed`；经权威测试报告+hash 记录可标 `verified`（注明依据）。不得因模型说“已完成/已验证”而提升等级。
- Source 不可变：修订来源应新建 Source 或标记 superseded；不修改历史 `locator`。
- 敏感文件不得未经授权被采集/发送到模型；附件采集受 ACL 与本地权限约束。

### 3.5 Revision

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| revision_id | string | 稳定 ID |
| space_id | string | 所属 Space |
| node_id | string | 所属 Node |
| parent_revision_id | string? | 上一版本；首版为 null |
| content_hash | string | 该版本完整文件字节 BLAKE3（64 hex） |
| blob_ref | string | `revisions/objects/<content_hash>`（内容寻址）或等效对象 key |
| author | object | `{principal_id, actor:"user"|"agent"|"policy"|"external"|"system", session_id?, proposal_id?}` |
| reason | enum/string | `create` / `edit` / `proposal_applied` / `external_edit` / `rename` / `metadata` / `revert` / `adopt` / `repair` |
| source_ids | array\<src_> | 变更证据 |
| created_at | string | 时间 |
| diff_summary | string? | 结构化/增量摘要（可重建，不作唯一历史） |

规则：

- 历史修订**只追加**；回滚/重写旧内容=以旧内容创建新 Revision（`parent` 指向当前版本），不修改旧行/旧 blob。
- Revision blob 在 `~/.leveler/mindspace/revisions/objects/<hash>` 内容寻址去重；当前 Vault 文件与当前 Revision hash 一致；外部编辑经 Reconcile 生成 `author.actor=external` 的 Revision，并在覆盖前保存旧版本 blob。
- 索引（FTS/关系/图）可重建；Revision、Proposal、Definition 审计不可当缓存清理。
- 保留策略：默认保留全部；删除受 Forget 规则约束（见 §7 与 storage-consistency）。
- 回滚规则：用户/授权提案可请求恢复到旧版本内容；必须生成新 Revision，保留原提案审计与冲突记录。

### 3.6 Observation

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| observation_id | string | 稳定 ID（可由 job_id+ordinal+content_hash 派生，持久化） |
| space_id | string | 所属 Space |
| source_id | string | 指向捕获来源（session/turn range 等） |
| kind | enum | `user` / `feedback` / `project` / `reference` |
| statement | string | 简洁事实陈述（≤1024B） |
| body | string? | 补充正文（≤8KiB） |
| topic_hint | string? | 主题提示（≤128B） |
| keywords / aliases | array\<string> | 检索词 |
| status | enum | `pending` / `claimed` / `proposed` / `archived` / `rejected` / `forgotten` |
| content_hash | string | 观察文件/内容 hash |
| created_at | string | 时间 |
| consumed_by_operation | string? | 消费它的 Dream/Proposal operation |
| origin | object | `extraction_model`, `prompt_version`, `job_id`, `observation_ordinal` |

约束：Observation 是提案的证据来源，不等于正式知识；不得直接写入 Vault 正文；可被 Proposal 引用，归档后仍可审计（除非被 Forget）。

### 3.7 Proposal

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| proposal_id | string | 稳定 ID |
| space_id | string | 所属 Space |
| kind | enum | `create_node` / `update_node` / `create_relation` / `update_relation` / `delete_relation` / `merge_nodes` / `split_node` / `set_status` / `attach_source` / `update_metadata` / `forget_node` |
| origin | object | `{actor:"dream"|"capture"|"user"|"policy", operation_id?, session_id?, model?}` |
| risk | enum | `low_auto` / `requires_approval` |
| state | enum | `pending` / `approved` / `applied` / `rejected` / `deferred` / `superseded` / `conflicted` |
| content_hash | string | 提案正文（changes+targets+evidence）的规范化 hash；审批绑定它 |
| base_targets | array | `[{node_id?, path?, base_revision_id?, base_content_hash?}]` |
| changes | array | 类型化变更（见下） |
| evidence_observation_ids / source_ids | array | 必填（至少一个可验证证据；用户直接创建可为其 user_note Source） |
| suppression_key | string | 归一化 `(space, kind, targets, normalized_change_hash)`，用于拒绝去重 |
| supersedes / superseded_by | string? | 提案替代链 |
| decision | object? | `{decision_id, actor_principal, decided_at, action, reason}`；一次审批绑定 content_hash |
| commit | object? | `{attempt, lease_generation, intent_id, applied_at, conflict?}` |
| created_at / updated_at | string | 时间 |
| last_error | string? | 有界错误（不泄漏凭据） |

`changes` 元素（示例集合）：

```json
{"op":"write_node","node_id":null,"path":"03-知识/rust-async.md","format":"markdown",
 "content":"---\n...\n---\n# ...\n","base_hash":null}
{"op":"patch_node","node_id":"nd_...","base_revision":"rev_...","unified_diff":"..."}
{"op":"set_frontmatter","node_id":"nd_...","base_revision":"rev_...","patch":{...}}
{"op":"add_relation","from":"nd_...","to":"nd_...","type":"depends_on","target_space_id":null}
{"op":"delete_relation","relation_id":"rel_..."}
{"op":"set_status","node_id":"nd_...","status":"superseded"}
{"op":"merge_nodes","sources":["nd_a","nd_b"],"destination":"nd_a","new_content_hash":"..."}
{"op":"delete_node","node_id":"nd_...","forget_reason":"obsolete|privacy|user_request|incorrect"}
```

风险判定（可配置、默认）：

- `low_auto`：向 inbox/新节点创建纯新增低风险知识、添加带明确证据的新关系、更新派生索引/元数据、追加未修改原判断的补充引用；
- `requires_approval`：修改用户亲自创建/编辑或标注重要的 Node 内容、`type=adr`/核心决策、merge/split/delete/forget、修改 access/policy/敏感共享、覆盖/替代现有结论、冲突裁决、任何无法确定低风险的变更。

### 3.8 AccessPolicy（V1 本地 + 云端预留）

```json
{
  "policy_id": "pol_01J8...",
  "space_id": "sp_01J8...",
  "tenant_id": "local",
  "owner_principal_id": "usr_local",
  "visibility": "private",
  "rules": [
    {"subject": {"kind":"principal","id":"usr_local"}, "actions":["read","write","propose","approve","admin"]},
    {"subject": {"kind":"role","id":"org:member"}, "actions":["read"], "resource_prefix": "03-知识/"}
  ],
  "require_auth": true,
  "default_effect": "deny"
}
```

- 检查发生在 capability API 边界（读/查询/图/提案/审批/提交/导出），不是仅在 UI。
- 本地默认单用户 `usr_local`；客户端名称/模型参数不能创造 principal 或绕过 ACL；云端由 host 认证后注入 principal。
- 对外链接/共享敏感需 `requires_approval` Proposal（`update_policy`/`share_node`）。
- 权限撤销立即影响后续查询与投影；已同步副本/索引按云端契约清理。

## 4. Markdown 与 frontmatter Schema

### 4.1 文件放置与目录建议

默认 Vault 用户目录（可扩展，不是关系/分类硬约束）：

```text
MindSpace/
├── 首页.md
├── 00-收件箱/
├── 01-项目/
├── 02-领域/
├── 03-知识/
├── 04-资料/
├── 05-导航/
└── 90-模板/
```

- 系统索引 Vault 内任意 `.md`（默认忽略 `.obsidian/`、`.trash/`、`.git/`、其他点目录、`.mindspace/` 内部元文件；可通过配置扩展 ignore）。
- 目录是人的组织习惯；类型/关系由 frontmatter 与 Node/Relation 表达，不要求文件位于固定目录。
- 不强制生成日记/日报/周报/月报。

### 4.2 Frontmatter 规范

使用标准 YAML frontmatter（`---` 包围）。最小严格字段（系统维护；用户可手写但不要求）：

```yaml
---
mkp_version: 1
mkp_space: sp_...
mkp_node: nd_...
mkp_type: note
mkp_title: "..."
mkp_status: active
mkp_created: 2026-12-22T03:00:00Z
mkp_updated: 2026-12-22T03:00:00Z
---
```

可选字段：

```yaml
mkp_valid_from: 2026-12-01
mkp_valid_until: null
mkp_trust: user_authored        # user_authored | evidence_backed | claimed | disputed | unknown
mkp_sources:
  - src_...
mkp_relations:
  - id: rel_...
    type: depends_on
    target: nd_...
    target_space_id: null       # 跨 Space 时填写
    status: active
    sources: [src_...]
mkp_tags: [rust, async]
mkp_aliases: ["tokio 运行时"]
```

规则：

- 未知 `mkp_*` 字段保留并原样写回，不静默删除（向前兼容）；未知普通 YAML 属性（用户/Obsidian 自定义）保留。
- 字符串值正确 YAML 转义；ID 不得为 YAML 布尔/number 误解析（始终带前缀字符串）。
- 正文是用户所有；系统不要求特定 H1/标题层级、不重排正文；仅在采用/编辑时保持正文逐字节不变，除非 Proposal/用户明确修改。
- 关系/来源的展示顺序保持稳定（按文件原顺序或配置规范化，写回时不无故重排用户内容）。
- 多值 string 列表亦接受 Markdown/YAML 常见写法（单行 flow 或短横线）；解析失败→该文件标记 `parse_error`，不覆盖，不进入关系投影。

### 4.3 关系同步模型（唯一权威与单向投影）

| 表示 | 权威位置 | 生成/维护方向 | 是否进入 typed graph |
| --- | --- | --- | --- |
| 正文 `[[Note Name]]` / `![[...]]` / Markdown 链接 | Markdown 正文（Obsidian 用户） | 仅由用户/明确内容修改；MindSpace 解析→派生链接索引 | 否（作为 `wikilink` 边单独展示） |
| `mkp_relations` frontmatter | 所属 Node 文件 | MindSpace/用户经 Proposal 或直接编辑写入；解析→`relations` 投影 | 是（语义图） |
| 反向关系/backlinks | 不落盘，查询时派生 | 仅用于 UI/图谱读取 | 否 |
| 重命名/移动导致 wikilink 目标变化 | 路径解析由索引重算；仅当用户/Proposal 修复链接时才改正文 | 单向：node_id 关系不受影响；wikilink 可断链报告 | 否 |

禁止：由 Wikilink 自动生成 typed relation；由 typed relation 自动在正文插入/修改 Wikilink；双向同步循环。Dream 若推断出关系，必须生成 `create_relation` Proposal（受策略约束）。

### 4.4 完整示例

#### 示例 1：CodeLeveler 项目主页（`01-项目/CodeLeveler.md`）

```markdown
---
mkp_version: 1
mkp_space: sp_01J8Z0PERS0000000000000001
mkp_node: nd_01J8Z0PRJ00000000000000001
mkp_type: project
mkp_title: "CodeLeveler"
mkp_status: active
mkp_created: 2026-12-22T03:00:00Z
mkp_updated: 2026-12-22T03:00:00Z
mkp_trust: user_authored
mkp_sources:
  - src_01J8Z0GIT00000000000000001
mkp_relations:
  - id: rel_01J8Z0REL00000000000000001
    type: belongs_to
    target: nd_01J8Z0AREA00000000000000001
    status: active
    sources: [src_01J8Z0GIT00000000000000001]
mkp_tags: [project, rust, agent-runtime]
---

# CodeLeveler

一个本地优先的 Coding Agent，基于通用 Agent Runtime 构建。

## 仓库
- Git remote: `github.com/dengmengmian/CodeLeveler`
- 默认分支：`main`

## 关键入口
- 架构决策见 [[ADR-0002 MindSpace 架构]]
- 记忆系统见 [[Rust 异步运行时]]
```

`src_01J8Z0GIT...` 记录 Git remote/当前提交（`observed`）；`belongs_to` 指向领域 Node（示例 4）。

#### 示例 2：技术知识节点（`03-知识/Rust 异步运行时.md`）

```markdown
---
mkp_version: 1
mkp_space: sp_01J8Z0PERS0000000000000001
mkp_node: nd_01J8Z0KNW00000000000000001
mkp_type: knowledge
mkp_title: "Rust 异步运行时"
mkp_status: active
mkp_created: 2026-12-22T03:10:00Z
mkp_updated: 2026-12-22T03:25:00Z
mkp_trust: evidence_backed
mkp_sources:
  - src_01J8Z0TOOL0000000000000001
mkp_relations:
  - id: rel_01J8Z0REL00000000000000002
    type: applies_to
    target: nd_01J8Z0PRJ00000000000000001
    status: active
    sources: [src_01J8Z0TOOL0000000000000001]
mkp_tags: [rust, async, tokio]
mkp_aliases: ["Tokio 运行时"]
---

# Rust 异步运行时

## 事实
- CodeLeveler 使用 Tokio 作为异步运行时；后台 worker 通过 `tokio::spawn_blocking` 执行 SQLite 操作。
- 来源：工具回执 `rg "tokio::spawn"` 的输出哈希见 Source 记录。

## 笔记
相关：[[CodeLeveler]]、[[订单结算规则]]
```

正文 `[[...]]` 只形成无类型 `wikilink` 边；`applies_to` 是类型化语义边。`evidence_backed` 由 Source 的 `observed` 等级与证据 hash 支撑，不由模型自行宣称。

#### 示例 3：架构决策（`03-知识/ADR-0002 MindSpace 架构.md`）

```markdown
---
mkp_version: 1
mkp_space: sp_01J8Z0PERS0000000000000001
mkp_node: nd_01J8Z0ADR00000000000000002
mkp_type: adr
mkp_title: "ADR-0002: MindSpace 采用共享 Memory Engine + 独立知识层"
mkp_status: active
mkp_created: 2026-12-22T03:30:00Z
mkp_updated: 2026-12-22T03:30:00Z
mkp_trust: user_authored
mkp_sources:
  - src_01J8Z0GIT00000000000000002
mkp_relations:
  - id: rel_01J8Z0REL00000000000000003
    type: supersedes
    target: nd_01J8Z0ADR00000000000000001
    status: active
    sources: [src_01J8Z0GIT00000000000000002]
  - id: rel_01J8Z0REL00000000000000004
    type: derived_from
    target: nd_01J8Z0KNW00000000000000001
    status: active
mkp_tags: [adr, architecture]
---

# ADR-0002: MindSpace 架构

## 决策
采用 `leveler-memory` + `leveler-mindspace` 方案，不改写通用 Runtime。

## 后果
- 知识变更全部经 Proposal / Commit Authority。
- 旧 Memory 数据不迁移，保留为只读备份。

## 关联
- 被替代决策：[[ADR-0001 旧记忆方案]]
- 运行证据见 [[Rust 异步运行时]]
```

`supersedes` 指向旧 Node。实际操作中新 Node 创建与旧 Node `mkp_status: superseded`（+ 可选 `mkp_superseded_by`）属于同一高风险 Proposal；只有用户批准或用户亲手编辑时生效。

#### 示例 4：训练/学习领域节点（`02-领域/力量训练.md`）

```markdown
---
mkp_version: 1
mkp_space: sp_01J8Z0PERS0000000000000001
mkp_node: nd_01J8Z0AREA00000000000000001
mkp_type: area
mkp_title: "力量训练"
mkp_status: active
mkp_created: 2026-12-22T03:40:00Z
mkp_updated: 2026-12-22T03:40:00Z
mkp_trust: user_authored
mkp_tags: [health, training]
---

# 力量训练

## 目标
- 每周三次基础力量训练；动作技术优先于重量。

## 记录
- 见 [[CodeLeveler 项目主页]]（示例中项目 belongs_to 本领域仅作演示，实际项目常归属“工程项目”）。
```

用户自建领域 Node 可自由放在任意目录；系统不对目录做强制分类。

#### 示例 5：PDF 证据关联（`04-资料/attention-is-all-you-need.pdf` + `03-知识/Transformer.md`）

Origin 文件中托管 PDF（`04-资料/attention-is-all-you-need.pdf`，未修改，内容 hash 记录在 Source）。知识 Node：

```markdown
---
mkp_version: 1
mkp_space: sp_01J8Z0PERS0000000000000001
mkp_node: nd_01J8Z0KNW00000000000000002
mkp_type: knowledge
mkp_title: "Transformer 注意力机制"
mkp_status: active
mkp_created: 2026-12-22T04:00:00Z
mkp_updated: 2026-12-22T04:00:00Z
mkp_trust: evidence_backed
mkp_sources:
  - src_01J8Z0PDF00000000000000001
mkp_tags: [ml, transformer]
---

# Transformer 注意力机制

## 要点
- 缩放点积注意力按 `QK^T / sqrt(d_k)` 计算权重（来源：原论文第 3.2.1 节）。

## 来源
- `04-资料/attention-is-all-you-need.pdf` 第 3–4 页；Source 记录 `page=3` 与 PDF 内容 BLAKE3。
```

对应 `state.sqlite` Source：

```json
{
  "source_id": "src_01J8Z0PDF00000000000000001",
  "space_id": "sp_01J8Z0PERS0000000000000001",
  "kind": "pdf_page",
  "locator": {
    "artifact": "04-资料/attention-is-all-you-need.pdf",
    "page": 3,
    "content_hash": "b3-<pdf-bytes-hash>"
  },
  "evidence_level": "observed",
  "artifact_ref": "04-资料/attention-is-all-you-need.pdf",
  "captured_at": "2026-12-22T04:00:00Z",
  "status": "active"
}
```

托管 PDF 本身是资源文件（可在 Vault 浏览）；其提取文本/页面定位属于 Source 记录；不得把云模型不可读的扫描 PDF 伪装成已读证据（`evidence_level=unknown` 或明确失败）。

#### 示例 6：知识替代与演化

旧决策 Node：

```markdown
---
mkp_version: 1
mkp_space: sp_01J8Z0PERS0000000000000001
mkp_node: nd_01J8Z0ADR00000000000000001
mkp_type: adr
mkp_title: "ADR-0001: 扩展旧记忆目录"
mkp_status: superseded
mkp_created: 2026-11-01T02:00:00Z
mkp_updated: 2026-12-22T03:30:00Z
mkp_trust: user_authored
mkp_superseded_by: nd_01J8Z0ADR00000000000000002
---

# ADR-0001: 扩展旧记忆目录

该方案已被 [[ADR-0002 MindSpace 架构]] 替代。

## 历史
- 2026-11-01 提出；2026-12-22 标记为 superseded。
```

- 旧文件正文/历史不被删除，只通过 `mkp_status` + relation 表达演化；Revision 保留 2026-11-01 版本与 2026-12-22 状态变更版本。
- `superseded_by` 是展示/便捷字段，关系真源仍是新 Node 的 `supersedes` frontmatter；若两者不一致，健康检查报告并以关系边为准（不静默改写）。

#### 示例 7：待确认 Proposal（存储于 `state.sqlite`，不是 Vault 文件）

```json
{
  "schema_version": 1,
  "proposal_id": "prop_01J8Z1DRM00000000000000001",
  "space_id": "sp_01J8Z0PERS0000000000000001",
  "tenant_id": "local",
  "kind": "update_node",
  "origin": {
    "actor": "dream",
    "operation_id": "dream_7f3a2...",
    "session_id": "sess_...",
    "model": "deepseek/deepseek-v4-pro"
  },
  "risk": "requires_approval",
  "state": "pending",
  "content_hash": "b3-<normalized-proposal-hash>",
  "base_targets": [
    {
      "node_id": "nd_01J8Z0KNW00000000000000001",
      "path": "03-知识/Rust 异步运行时.md",
      "base_revision_id": "rev_01J8Z0REV00000000000000003",
      "base_content_hash": "b3-<current-file-hash>"
    }
  ],
  "changes": [
    {
      "op": "patch_node",
      "node_id": "nd_01J8Z0KNW00000000000000001",
      "base_revision": "rev_01J8Z0REV00000000000000003",
      "old_text": "- 后台 worker 通过 `tokio::spawn_blocking` 执行 SQLite 操作。",
      "new_text": "- 自动 Capture/Dream 使用独立 worker 执行 SQLite 与模型操作，避免阻塞会话 turn。"
    }
  ],
  "evidence_observation_ids": ["obs_01J8Z1OBS00000000000000001"],
  "source_ids": ["src_01J8Z0TOOL0000000000000001"],
  "suppression_key": "b3-<space+target+normalized-change>",
  "decision": null,
  "commit": null,
  "created_at": "2026-12-22T04:10:00Z",
  "updated_at": "2026-12-22T04:10:00Z",
  "last_error": null
}
```

UI 展示（TUI/Desktop 同协议）：

```text
Proposal prop_...  pending  需审批
类型: update_node    来源: Dream（session …）   证据: obs_... → Source src_...(observed)
目标: 03-知识/Rust 异步运行时.md（base rev rev_...）
差异:
- 旧: 后台 worker 通过 tokio::spawn_blocking 执行 SQLite 操作。
+ 新: 自动 Capture/Dream 使用独立 worker 执行 SQLite 与模型操作，避免阻塞会话 turn。
操作: 批准 / 拒绝 / 暂缓
```

批准时 `Decision` 记录 `content_hash`、`approver principal`、时间；若目标文件 hash 已变，提交返回 `conflicted`，不覆盖用户更新。

## 5. Proposal 状态机与幂等/冲突语义

### 5.1 状态定义

| 状态 | 含义 | 终态 |
| --- | --- | --- |
| `pending` | 待决定（高风险或用户可选） | 否 |
| `approved` | 已批准（人工或低风险 policy），等待/正在提交 | 否 |
| `applied` | 变更已成功写入 Vault 并产生 Revision/投影 | 是（成功） |
| `rejected` | 用户/策略拒绝，带原因 | 是 |
| `deferred` | 暂缓（用户选择或当前无安全落点/容量延迟），带原因 | 否（可显式恢复） |
| `superseded` | 被同目标/同谱系更新提案替代 | 是 |
| `conflicted` | 提交前/提交时 base 校验失败或外部编辑冲突 | 是（需新提案） |

> 说明：清单要求 `pending/approved/rejected/deferred/superseded/conflicted`。为严格区分“审批决定”与“知识效果事实”，增加 `applied` 作为成功终态；批准不等于已写入。

### 5.2 合法转换

| From | To | 条件/动作 |
| --- | --- | --- |
| (new) | pending / approved | 高风险→pending；`low_auto`→approved（记录 policy actor） |
| pending | approved | 有权限 principal 批准，记录 decision 绑定 content_hash；提交前置检查通过 |
| pending | rejected | 用户拒绝；写 suppression_key 与 reason |
| pending | deferred | 用户暂缓或容量延迟（`batch too large` 等有界原因）；记录 reason |
| pending | superseded | 新提案取代（目标/谱系相同且有权限） |
| pending | conflicted | 创建后任何变更前发现 base 已不存在/不匹配（可由提交预检触发） |
| deferred | pending / rejected / superseded | 显式恢复（新证据/用户操作）或拒绝/替代；不得定时自动循环 |
| approved | applied | Commit Authority：base CAS 通过，文件写入并产生 Revision，状态投影完成 |
| approved | conflicted | 提交时 base 校验失败或外部修改竞争，用户字节已恢复 |
| approved | approved | 可重试提交失败（`commit.attempt++`，last_error 记录；不重复写文件） |
| rejected | — | 终态；同 `suppression_key` 自动提案不再生成（除新证据指纹或用户显式解除） |
| applied / conflicted / superseded | — | 终态；后续变更用新 Proposal |

### 5.3 并发与幂等

- 所有状态转换在 `state.sqlite` 的 `IMMEDIATE` 事务中执行，并校验：
  - 目标状态（CAS `WHERE proposal_id=? AND state=? AND content_hash=?`）；
  - 调用者 principal 有该 Space 对应权限（approve/propose 等）；
  - 若批准触发提交，还校验 scope `commit_lease` 与 generation。
- **审批幂等**：同一 `decision_id` 或重复 approve 请求返回已记录的 decision，不重复产生提交；decision 绑定 `content_hash`，提案内容一旦变化（不允许原地变化）旧批准失效。
- **提交幂等**：`commit.intent_id` 持久化；同一 proposal 重试/崩溃恢复依据 intent 与文件实际 hash 判断已应用/需重试/冲突；已 `applied` 返回已有 revision 列表。
- **提交前 CAS**：重读所有 base target 与 Vault 实际字节哈希；任一不匹配→`conflicted`（不产生任何文件写入/Revision）。
- **拒绝抑制**：`rejected_suppressions(space_id, suppression_key, evidence_fingerprint, rejected_at)`。Dream 生成提案前检查；仅当新的独立证据指纹（新 Source/Observation hash）或用户显式重新请求时可生成新提案；不得每次 Dream 原样重复 pending/rejected 提案。
- **重启恢复**：decision 持久化后在提交前崩溃→恢复时 `approved` 继续提交；提交中崩溃→按 intent 和 Vault hash roll-forward/rollback/conflicted；`pending` 保持待审；客户端重连通过查询重建 UI，不依赖丢失的本地状态。

## 6. 校验规则（实现必须强制）

1. 路径必须为 Vault 相对、无 `..`、无绝对路径、无符号链接逃逸；写入类 Proposal 的目标路径必须通过 Vault 根 containment 且不与忽略目录重叠（`.obsidian`、`.mindspace` 等受保护）。
2. Node ID / Space ID 格式与归属匹配；一个 Node 只能属于一个 Space；一个 Node ID 在 Reconcile 中不得映射多个文件。
3. 文件 max 大小：Vault Markdown 建议上限 256KiB（读取/写入均 bounded，可配置但必须有硬上限）；附件大小独立按类型策略限制并记录 hash；超限拒绝/Dream defer，不截断用户文件。
4. Relation 类型必须在允许集合或已注册扩展；target 存在或显式允许 dangling（提案时目标必须存在且可见；外部编辑造成的断链报告）。
5. Evidence 必须来自该 Space 已持久化的 Observation/Source，并属于当前 Dream claim（若来自自动整理）；不允许模型引用不存在的证据 ID。
6. Source `evidence_level` 不可被模型输出提高；系统按 locator 校验（commit 存在/测试报告 hash/工具结果）后设置。
7. secret 形态不得写入 Observation/Vault/Proposal 内容：模型输入输出均经脱敏；Vault 写入前检测并拒绝/脱敏，不把凭据落盘。检测失败 fail closed（不输出假成功）。
8. 被 tombstone/forgotten 的 Node 路径、ID、来源或内容指纹不得被任何 proposal/capture/adopt 重新创建，除非用户显式解除。
9. 需审批而绕过的直接自动写入：Commit Authority 必须拒绝（非低风险 policy 不得自动通过）。
10. 版本化：未知 `mkp_version` 大于当前支持 → 文件只读、不自动改写、报告需升级；未知对象字段保留。

## 7. 版本与兼容

- `mkp_version: 1` 为当前协议；未来兼容需：未知 frontmatter 字段原样保留；新增 relation 类型/对象字段为可选；状态机新增状态需映射旧终态；数据库 schema 通过 `state_schema_version` 迁移并保持旧读到新映射策略（fail closed on unknown persisted status）。
- Vault 是开放格式：无 MindSpace 时用户仍可用 Obsidian 读取/编辑（系统字段是可读 YAML）。不依赖 Obsidian 插件才能工作；不使用专有二进制数据库作为知识正文。
- 变更协议需显式迁移流程、备份与回滚；不得静默改变已有字段语义。
