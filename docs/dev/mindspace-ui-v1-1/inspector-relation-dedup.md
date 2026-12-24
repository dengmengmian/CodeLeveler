# Inspector 关联信息去重

## 问题与根因（修改前真实界面）

- 在隔离 Vault 打开「产品架构」时，Inspector「关联」页把同一关联实体 `Memory Engine` 分别显示为三条独立入口：
  - 「语义关系」：来自 `read_mind_space_node` 返回的 `detail.relations`；
  - 「反向链接」：来自 `query_mind_space_graph` 的入向边，其中同时混入 `kind === 'relation'` 的正式关系；
  - 「Wikilink」：来自 `detail.wikilinks` 的未解析原始字符串。
- 同一实体同时存在 `supports` 正式关系、正文 Wikilink 与反向引用（且 `detail.relations` 本身已包含入向/出向）时，列表按数据源分栏重复展示，用户容易误认为是不同知识。修改前真实 Electron 文本记录：`语义关系 → Memory Engine / 反向链接 Memory Engine / WIKILINK Memory Engine`（见 `evidence/before/inspector-before-light-1280.png`）。

## 去重规则（`src/mindspace/related.mjs`）

纯函数 `buildRelatedEntities({ nodeId, spaceId, detail, graph, knownNodes, knownAssets, resolveWikilink })` 输出统一的实体列表：

| 实体类型 | 身份键 | 说明 |
| --- | --- | --- |
| Node | `node:<spaceId>:<node_id>` | 以稳定 Node ID 去重；**绝不按标题合并** |
| Asset | `asset:<spaceId>:<asset_id>` | 由 Wikilink 解析到资料时使用 Asset ID |
| Unresolved | `unresolved:<spaceId>:<slug>` | 无法解析的 Wikilink，仅展示、不可打开 |

- 同一键下的不同关系保存在 `entity.relations[]`：
  - 正式关系按 `relation_id` 合并来源（`detail.relations` 与 `graph.edges(kind=relation)` 去重，不丢 `sources`），保留 `relation_type`、`status` 与方向（`from_node_id === 当前节点 ? outgoing : incoming`）；
  - 正文 Wikilink 记录为 `kind=wikilink, direction=outgoing`；
  - 图谱入向 Wikilink 边记录为 `kind=wikilink, direction=incoming`（反向引用/反向链接）；
  - 同实体再次出现时只追加关系，不新增行。
- 图数据必须属于当前 Space：`graph.space_id !== 当前 spaceId` 时整份忽略；跨 Space 关系目标（`target_space_id` 不同）使用独立 `node:<targetSpace>:<id>` 键并标记不可在本地打开，避免同名笔记跨 Space 合并。
- 目标可用性：Node 必须存在于当前已知节点集合且状态不是 `deleted/forgotten`；dangling 关系边在没有已知节点时标记不可用；未解析 Wikilink 标记 `Wikilink 目标未解析`。不可用实体渲染为 `div[aria-disabled="true"]`（非 `<button>`），带「不可打开」徽标，不绑定打开处理器。
- UI 结构（`workspace.mjs → paintNoteRelated`）：
  - 每个实体卡片 `.ms-related-entity[data-entity-key][data-entity-id][data-available][data-relation-count]`；
  - 可打开时标题为按钮 `.ms-related-open`，点击 Node 调 `openNote`（Wikilink 带 anchor 时继续调用既有锚点滚动），点击 Asset 调 `openAsset`；
  - 关系摘要 chip 保留方向/类型（如 `→ 支持`、`← 依赖`、`Wikilink`、`反向引用`），并带 `data-relation-kind/direction/type/status`；
  - 「关系详情（N）」`<details>` 列出每条底层关系的类型、原始 `relation_type`、`relation_id`、方向、状态与 Source 按钮；
  - Source 按钮切回 Inspector「来源」页并高亮/滚动到对应 source；若来源详情不在当前笔记 `detail.sources` 中，诚实显示「关系来源」占位卡，不伪造原件信息；
  - 通过 `inspectorRelatedSelection` 记录从该笔记点击过的实体，历史返回后 `.ms-related-entity.active` 正确高亮。

## 测试与真实验收

单元测试（`test/mindspace-related.test.mjs`，4 项）覆盖：同 Node 多来源合并、多正式关系/反方向、跨 Space 同名拆分与陈旧 graph Space 忽略、Asset/Unresolved/Deleted/Source 保留。

真实 Electron（`scripts/mindspace-ui-v1-1.mjs`）检查：

| 检查 | 结果 |
| --- | --- |
| `inspector_entity_dedup`：`Memory Engine` 只出现 1 个卡片，key `node:<space>:<id>` | PASS |
| `inspector_relation_semantics_preserved`：4 条关系（出向 supports、入向 depends_on、出向 Wikilink、入向反向引用） | PASS |
| `inspector_backlink_preserved`、`inspector_relation_sources_preserved` | PASS |
| `inspector_unavailable_targets_not_openable`：dangling Node / 未解析 Wikilink 均非按钮且 `aria-disabled=true` | PASS |
| `inspector_related_opens_note`、`inspector_selected_related_highlight`、`inspector_relation_source_jump` | PASS |
| `inspector_responsive_960`、深/浅色截图 | PASS |
| `inspector_graph_relation_semantics_consistent`：新关系提交后仍为单卡片且关系数/类型与图谱语义一致（5 条） | PASS |
| `space_isolation_no_cross_space_merge`：切到同状态库的另一个 Space，同名 Memory Engine 不显示当前 Space 的关联 | PASS |
