# MindSpace UI V1.1 · Final Report

## 结论

MindSpace UI V1.1 三项定向 UX 改进均已在真实 Electron + 真实 Runtime 中完成实现与验收，并安全合入本地 `main` 后从干净源码重新构建复验：

- **Inspector 关联实体去重**：同一 Node/Asset 仅保留一个入口，保留全部正式关系类型/方向/Source 与 Wikilink/反向引用；不可用目标不可打开；跨 Space 同名不合并。
- **长 Diff 审核操作固定**：审核详情主体与底部操作区分离，50/300/1000 行长 Diff 下操作始终可见、内容可完整滚动/截断状态明确且不遮挡；状态机/CAS/冲突/轮询/键盘/响应式全部验证。
- **Frontmatter 编辑体验**：默认折叠为只读属性摘要，支持主动展开、完整 Markdown 源码切换；非法 YAML 保留完整源码并明确告警；正文/属性保存均原字节保留未触碰 Frontmatter，继续走 Revision/CAS/Authority。

**最终状态：`OVERALL_UI_V1_1 = CLOSED`（本地 macOS UI V1.1 范围）；`LOCAL_MAIN_INTEGRATION = PASS`；`FINAL_MAIN_VALIDATION = PASS`；`UI_V1_1_CLEANUP = PASS`；`RELEASE_READINESS = NOT_GO`；`INSTALLED_VERSION_UPDATED = NO`。** 真实 Obsidian.app GUI 未启动，`FRONTMATTER_OBSIDIAN = NOT_TESTED`（文件级 Obsidian 兼容外部编辑/Properties/CAS 已 PASS）。

## 身份与交付物

| 项 | 值 |
| --- | --- |
| 起始本地 main | `b14512cf3b51ee2c930a67cf33eaf1065feaf37f` (Tree `404e6dc5fb2359ca362302e1acb37e540996a4f5`) |
| 分支 / Worktree | `mindspace-ui-v1-1` / `CodeLeveler-mindspace-ui-v1-1` |
| 最终源码提交 / Tree | `c50c754c43e59c83b7ae97937c78c6e5a85c5f6b` / `e12e30a0a5afa780c77af90ffc1bba1927766787` |
| 最终 main 集成 | fast-forward `b14512cf..c50c754c`，随后 docs-only 报告/证据提交 |
| Debug Runtime Binary | `1.0.30 (c50c754c43e5)`，`353,360,936` bytes，SHA-256 `884d17f959b51b7db2e1f8b8a8e7fa34b4c7dbfdfe75a1efc8f598ad95a6bdf3` |
| Desktop Build Identity | source-run Electron 44.5.1，`npm run build` / lint / typecheck / unit PASS |
| 真实 Electron 验收 | V1.1 **68/68 PASS / 0 renderer error / 17 screenshots**；最终 main 同步复验 PASS |
| 回归套件 | UI V1 104/104；UX closure 42/42；final visual 15/15（40 screenshots）；Desktop unit 457；Rust targeted 53/177/17；arch PASS |
| 安装/发布 | 未 Push/Tag/Release；未替换 `/opt/homebrew/bin/leveler`；真实 Vault 未触碰 |

## 18 问回答

1. **Inspector 原来为什么重复展示关联笔记？**
   - `paintNoteRelated` 分别从 `detail.relations`（已包含双向正式关系）、图谱边（反向链接里又包含 `kind=relation` 的入向关系）与 `detail.wikilinks` 三个投影源直接渲染；同一个实体同时有正式关系、正文 Wikilink 与反向链接时就会按数据源出现 3 行（修改前真实截图与文本见 `evidence/before/inspector-before-light-1280.png`）。

2. **新的去重规则是什么？**
   - 新增纯函数 `buildRelatedEntities()`：以 `node:<spaceId>:<nodeId>` / `asset:<spaceId>:<assetId>` / `unresolved:<spaceId>:<slug>` 为稳定身份合并；正式关系按 `relation_id` 跨 `detail.relations` 与 `graph` 去重并合并 `sources`；Wikilink/反向引用并入同实体；不按标题合并。

3. **是否完整保留不同关系类型、方向与 Source？**
   - 是。实体 chip 保留 `data-relation-kind/direction/type/status`（如 `→ 支持`、`← 依赖`、`Wikilink`、`反向引用`）；「关系详情」逐条列出原始 `relation_type`、`relation_id`、方向、状态与 Source 按钮；Source 可跳转到 Inspector 来源页并高亮，关系来源不在笔记来源详情内时显示诚实占位卡。验收断言 Memory Engine 单卡片保留 4 条关系，并在新增关系提交后保持 5 条一致。

4. **长 Diff 审核按钮现在是否始终可见？**
   - 是。详情主体 `.ms-review-detail-body` 可滚动，`.ms-action-row.ms-review-actions` 以 `position: sticky; bottom: 0` 固定在滚动视口底部；50/300/1000 行提案及 1600/1280/960 × 浅/深色均实测按钮在视口内，滚动前后位置差 ≤1px。

5. **长 Diff 是否仍可完整阅读？**
   - 是。300 行提案完整渲染可滚到 `ALPHA_LONG_DIFF_300 LAST`，滚到底正文底边不高于操作栏顶边；1000 行提案后端正式有界 Diff 截断（显示 `diff too large…1015 added lines omitted` + 截断横幅），但仍可在「提案候选版本」详情读取含最后一行的完整候选内容，未缩短真实 Diff。

6. **不同审核状态的操作是否正确？**
   - 是。50 行提案验证 pending（拒绝/暂缓/批准）→ deferred（拒绝/恢复）→ resume → pending → approved（提交应用，无批准）→ applied（无批准/提交/恢复）经 Authority 落盘；1000 行验证 reject（无批准/提交/恢复）；冲突提交显示冲突/重新评估/保留人工版本且不覆盖 Vault；关系提案批准/提交成功。按钮在 action 进行中保持禁用，CAS/冲突/未知由 Runtime 语义继续兜底。

7. **Frontmatter 当前默认如何显示？**
   - 编辑模式默认「正文」视图：CodeMirror 文档仍是完整原始 Markdown，但顶部 YAML 经 `Decoration.replace` 折叠为低干扰摘要卡（`Frontmatter · MindSpace 元数据 N · 自定义属性 M`，含托管字段与自定义属性 chip、「展开属性」按钮）。阅读模式仅剥离含合法托管 `mkp_*` 的 Frontmatter。

8. **用户如何切换完整 Markdown 源码？**
   - 编辑格式栏显式「正文 / 完整源码」切换；点「完整源码」后所有原始 Markdown（注释、未知字段、多行标量、Frontmatter）可见可编辑，按钮状态/`data-frontmatter-view="source"`/提示同步；切回正文恢复折叠。用户也可在正文视图点「展开属性」仅显示原始属性行。

9. **保存正文是否做到 YAML 无损？**
   - 是。Frontmatter 从不被反序列化重写；保存发送完整原文，仅正文改变。实测保存前后 Frontmatter 前缀逐字节一致，保留字段顺序、注释、单双引号、数组、多行标量、非 ASCII、自定义未知字段与 CRLF 原字节；源码手改单个属性行也只改变该行其余字节不变。

10. **Obsidian 外部编辑能否正确处理？**
    - 文件级验证 PASS：外部改写 Frontmatter（author→李四 + obsidian_field）后 watcher reconcile，MindSpace 重新打开显示新摘要；再保存正文保留外部属性；脏草稿期间外部再次修改 Frontmatter 触发 CAS 冲突，Vault 保持外部版本、本地草稿仍在冲突面板、重新加载后视图干净。**真实 Obsidian.app GUI 未启动：`FRONTMATTER_OBSIDIAN = NOT_TESTED`**，不冒充 GUI 验收。

11. **CodeMirror 编辑、Revision、CAS 是否保持？**
    - 是。Editor Adapter 继续封装全部 CM6 类型（仅新增 vendor 导出），默认视图/选区守卫/格式栏/主题/只读/草稿恢复不变；正文与源码属性保存均产生新 Revision 且 `content_hash`/`current_revision_id` 变化；冲突后重新加载可回到干净阅读视图；跨重启草稿折叠恢复并保存成功。

12. **独立 MindSpace 窗口与 Chat 是否互不干扰？**
    - 是。V1.1 与 V1 回归均验证独立 BrowserWindow、重复打开聚焦、单共享 Bridge、双窗口同时存活、Chat 内容未被 MindSpace 打开/编辑改变、重启恢复会话与工作区草稿。

13. **真实 Electron 与响应式验收是否通过？**
    - 是。真实 Electron 44.5.1 + 真实 debug Runtime + 共享 Bridge + 隔离 HOME/Vault/workspace + 本地测试 SSE Provider：V1.1 68/68、UI V1 104/104、UX closure 42/42、final visual 15/15，全部 0 renderer error；1600/1280/960 浅/深色、960 无横向溢出/Inspector overlay 均 PASS。

14. **三处 UI 的前后截图是否完整？**
    - 是。Before：`evidence/before/inspector-before-light-1280.png`、`frontmatter-before-light-1280.png`、`review-long-diff-before-light-1280.png`（+ bottom）；After：`evidence/real-electron/v11-inspector-after-*`、`v11-frontmatter-after-*`（+ expanded/source/invalid）、`v11-long-diff-after-*`（+ 1000 截断/bottom/1600），以及 960 深/浅色关键适配。数据差异（Before 长 Diff 夹具 240 行 / After 300 行）在 `design-before-after.md` 已披露。

15. **是否安全合入最新本地 main？**
    - 是。集成前确认 main 干净且无并行 worktree；以 fast-forward `b14512cf..c50c754c` 合入，无 reset/rebase/force/stash/push，保留全部历史与并行任务。

16. **最终 main 是否从干净源码重新构建与复验？**
    - 是。在最终 main 干净源码（`c50c754c`）重新构建 debug Runtime（版本 `1.0.30 (c50c754c43e5)`，SHA-256 `884d17f9…`），并复验 Desktop 457/lint/typecheck/build、V1.1 68/68、UI V1 104/104、UX closure 42/42、final visual 15/15、cargo check workspace all targets PASS、arch PASS；证据在 `evidence/final-main/`。

17. **是否完成遗留清理？**
    - 是。清理本轮测试 HOME/profile、临时 workspace、临时 Cargo 配置、临时 node_modules 拷贝，以及已合并的 `mindspace-ui-v1-1` worktree 与分支；保留正式报告、截图与证据；失败历史截图保留在 `evidence/history/`。未触碰用户真实 Vault、旧 Memory、其他任务 worktree 或 `/opt/homebrew/bin/leveler`。

18. **还有哪些 NOT_TESTED 和发布阻塞？**
    - `FRONTMATTER_OBSIDIAN = NOT_TESTED`（真实 Obsidian.app GUI 未启动；文件级兼容 PASS）。
    - Windows/Linux 实机未验（仅 macOS arm64 本地验证）。
    - 真实外部模型 Provider 未在本轮重跑（隔离 SSE 测试 Provider 不等于真实外部 Provider；沿用 R5 Final 历史证据）。
    - 极端 YAML 结构（非普通映射/序列/块标量/流式集合）可能被保守降级为「完整源码 + 告警」，不会重写文件。
    - 插入的新行换行符由编辑器输入决定；既有 CRLF Frontmatter/正文未触碰字节完全保留。
    - 正式发布资格仍 `NOT_GO`；未 Push/Tag/Release，未替换安装二进制。

## 测试结果汇总

| 套件 | 结果 | 证据 |
| --- | --- | --- |
| Desktop unit | 457 PASS / 0 fail | `evidence/final-main/validation/desktop-unit.log` |
| Desktop build/lint/typecheck | PASS | `evidence/final-main/validation/desktop-*.log` |
| V1.1 real Electron | 68 PASS / 0 fail / 0 errors / 17 PNG | `evidence/final-main/real-electron/acceptance.json` + `evidence/real-electron/`（分支） |
| UI V1 regression | 104 PASS / 0 fail / 0 errors / 19 PNG | `evidence/final-main/ui-v1/acceptance.json` |
| UX closure regression | 42 PASS / 0 fail / 0 errors / 17 PNG | `evidence/final-main/ux-closure/closure-evidence.json` |
| final visual regression | 15 PASS / 0 fail / 0 errors / 40 PNG + gallery | `evidence/final-main/final-visual/` |
| `cargo check --workspace --all-targets --locked` | PASS | `evidence/final-main/validation/workspace-check.log` |
| `./dev arch` | PASS（50/64/0） | `evidence/final-main/validation/arch-gate.log` |
| Rust targeted | 53 + 177 + 17 PASS | `evidence/final-main/validation/rust-*.log` |

## 历史失败与修复记录

开发期间失败均在验收脚本/证据采集层（非产品缺陷）：最早的 fixture 断言 `parse_errors` 数量因初始化 space_id 取错、基线截图脚本 workspace realpath；V1.1 脚本迭代中修正 proposal 标题实际显示为 filename、update plan item 缺 evidence、960 Inspector 为设计 overlay、Act 保存后 reload 竞态等待、冲突本地草稿断言位置、截断 marker 选择器等。每次修复后重新执行完整套件；最终一套 68 检查在分支与最终 main 均全绿，0 renderer error。保留一张早期失败截图于 `evidence/history/v11-development-failure.png` 供追溯。
