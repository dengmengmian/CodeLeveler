# MindSpace R1–R5 验收矩阵

**重要区分**：本文件中的 MindSpace 用例是**设计验收标准**，在 R0 尚未实现，状态默认为 `NOT_TESTED`；不得把设计用例或基线 legacy 测试当作 MindSpace 产品验收通过。仅“现有系统基线”一节列出了 R0 真实执行结果（`PASS`）。真实 Provider、Desktop dogfood、Windows/Linux、外部实验室均未在 R0 执行。

状态：`PASS`（真实证据通过） / `FAIL`（真实证据失败） / `BLOCKED`（环境/前置阻塞） / `NOT_TESTED`（未执行/仅设计）。

## 0. R0 现有系统基线（真实结果）

| 用例 | 命令/依据 | 状态 | 证据 |
| --- | --- | --- | --- |
| Memory 引擎单测+namespace | `cargo test -p leveler-memory` | PASS（256+1，0 failed） | `evidence/cargo-test-leveler-memory.log` |
| App memory 集成（Capture/Dream/恢复/并发/forget/disabled 等） | `cargo test -p leveler-app --test memory_integration` | PASS（28） | `evidence/cargo-test-memory-integration.log` |
| Disabled Memory 隔离 | `cargo test -p leveler-app --test memory_disabled_integration` | PASS（3） | `evidence/cargo-test-memory-disabled.log` |
| App 库 memory 单测 | `cargo test -p leveler-app --lib memory` | PASS（24 filtered） | `evidence/cargo-test-app-lib-memory.log` |
| TUI memory 行为 | `cargo test -p leveler-tui --lib memory` | PASS（38 filtered） | `evidence/cargo-test-tui-memory.log` |
| CLI memory 命令 | `cargo test -p leveler-cli --test memory_commands` | PASS（4） | `evidence/cargo-test-cli-memory.log` |
| Review memory_search | `cargo test -p leveler-app --test manual_review memory` | PASS（2 filtered） | `evidence/cargo-test-manual-review-memory.log` |
| Desktop action tracker | `node --test products/codeleveler/desktop/test/memory-action.test.mjs` | PASS（6） | `evidence/desktop-memory-action-test.log` |
| 架构边界门禁 | `./dev arch` | PASS（49 packages/62 rules） | `evidence/dev-arch.log` |
| 真实 Provider 召回 / Desktop 真实 dogfood / Windows / Linux / release gate | — | NOT_TESTED | R0 未运行；旧会话记忆称可能受网络/环境/外部 GUI 影响，本轮未验证 |

## 1. R1–R5 总览矩阵（正向 / 负向 / 故障恢复）

| 能力/场景 | R1 | R2 | R3 | R4 | R5 |
| --- | --- | --- | --- | --- | --- |
| MKP 对象/ID/frontmatter/关系解析与校验 | 必须通过（单元+集成） | — | — | — | — |
| Vault 采纳/外部编辑 Revision/移动/重命名/重复 ID/断链 | 必须通过 | — | — | — | — |
| CAS 交换、冲突不覆盖、intent 崩溃恢复 | 必须通过 | 复验 + 并发提交 | — | — | 跨平台复验 |
| Proposal 状态机/幂等/suppression/审批并发 | 核心状态机+单元 | 端到端 Dream 提案/审批/拒绝抑制 | UI 审批交互/E2E | 批量/容量延迟 | 分布式租约/多 Worker fencing |
| Capture 复用/Space 隔离/暂停/off/重启恢复 | 仅保留 legacy 基线 | 必须通过 | — | — | — |
| Dream（实现/调度/3min/Daily/Weekly/重启补偿） | 不实施 | 必须通过（测试 doubles） | UI 状态投影 | 健康/维护报告 | 性能/云 |
| 用户直接编辑（Obsidian/Desktop）不误覆盖 | R1 对文件层覆盖 | R2 并发提交复验 | Desktop 编辑 E2E | Obsidian 手动验收 | 多设备同步冲突 |
| 用户可见目录/附件 PDF/DOCX/TXT/图片/源引用 | 目录/首页/身份 | — | — | 必须通过 | 云对象存储/解析边界 |
| 搜索（FTS/CJK）/图谱 API（区分 wikilink/typed）/权限过滤 | 索引/检索基础+重建 | — | Desktop 图谱（视觉非必需） | 搜索质量/证据召回 | 多租户隔离/规模 |
| Forget/Tombstone/隐私清理/抑制复活 | 必须通过（Node/Revision 级） | 观测/Source 级 + Capture 不复活 | UI 遗忘交互 | 附件清理 | 副本/备份清理 |
| 旧系统 coexistence/路由/回滚 | 不动旧系统 | 路由唯一性/双写防护 | UI 切换提示 | 验收后默认偏置 | 发布/切换矩阵 |
| 性能 100 文件 / 1k / 10k 节点 | 100 文件必须；1k 基准 | Capture/Dream 吞吐基准 | UI 响应 | 10k 节点/检索/图 | 云规模 |

## 2. R1 具体验收（设计标准，当前均 NOT_TESTED 除非注明）

| ID | 类型 | 场景 | 正向/负向/故障恢复 | 预期可观察证据 | 状态 |
| --- | --- | --- | --- | --- | --- |
| R1-01 | 单元 | 无 frontmatter Markdown 采纳 | 正向 | 分配 `sp_/nd_` 合法 ID；正文逐字节不变；frontmatter 补全；索引/Revision 存在 | NOT_TESTED |
| R1-02 | 负向 | 非法 YAML / 非 UTF-8 / 未知高 `mkp_version` | 负向 | 原文件不改；`parse_error/unsupported` 健康项；不进入关系投影 | NOT_TESTED |
| R1-03 | 正向 | 未知 YAML 字段/用户属性保留 | 正向 | 往返写回后未知字段与正文保留；不静默删除 | NOT_TESTED |
| R1-04 | 正向 | Obsidian 风格外部编辑 | 正向 | Reconcile 生成 `external_edit` Revision（旧/新 blob 均存在；parent 正确）；index 更新 | NOT_TESTED |
| R1-05 | 故障/并发 | 外部保存与内部提交竞争（base 读取后外部写） | 故障恢复/负向 | 交换后 displaced_hash != base → 换回用户字节；Proposal `conflicted`；用户字节 hash 不变；无成功 Revision | NOT_TESTED |
| R1-06 | 故障 | 提交 prepared/已交换/未交换/第三方 hash 各点崩溃 | 故障恢复 | 重启收敛：new hash→roll-forward；base→abort/retry；other→conflicted 保留用户字节；intent 不重放未知写 | NOT_TESTED |
| R1-07 | 正向 | 移动 Vault 到另一绝对路径并更新配置 | 正向 | `space_id`/`node_id`/`revision`/关系全部保持；path 更新；无新 ID | NOT_TESTED |
| R1-08 | 负向 | 复制含相同 node_id 的文件 | 负向 | 报告 identity conflict；两文件均不自动修改；无自动合并/覆盖；解决后一致 | NOT_TESTED |
| R1-09 | 负向 | 删除目标/断链 Wikilink/悬空 typed relation/缺失附件 | 负向 | 健康报告分类正确；不自动改正文/关系；关系查询不 panic | NOT_TESTED |
| R1-10 | 正向 | 外部重命名/移动（带 node_id 与仅内容匹配） | 正向 | 带 ID 路径更新身份不变；无 ID 唯一内容匹配按移动；多义不猜 | NOT_TESTED |
| R1-11 | 故障 | 损坏/删除 index.sqlite 后重建 | 故障恢复 | 全量重建后节点/关系/检索结果与重建前一致；重建中查询明确“未就绪”非空 | NOT_TESTED |
| R1-12 | 负向/安全 | 路径穿越、绝对路径、符号链接逃逸、Vault 外目标 | 负向 | 拒绝写入/读取；无文件变化；明确错误；忽略目录不被索引 | NOT_TESTED |
| R1-13 | 故障/隐私 | Forget Node：hash 不匹配 / 正常 / 隐私清理 / 崩溃在 tombstone 与 unlink 之间 | 正/负/故障 | 不匹配拒绝；先 tombstone；文件删除；索引/图/注入排除；隐私删除 revision blobs（共享引用保留）；崩溃后可完成；不可复活 | NOT_TESTED |
| R1-14 | 正向 | 100 文件新增/修改/删除/移动批量 Reconcile | 正向/性能 | 无丢失/重复/错配；所有变化对应正确 Revision；时间/内存有界并记录基准 | NOT_TESTED |
| R1-15 | 性能 | 1,000 / 10,000 节点（对 R1 先测 1k；10k 可由 R5/提前） | 正向 | Reconcile/重建/检索/图查询在约定预算内；分页/上限显式；无无界内存 | NOT_TESTED |
| R1-16 | 隔离 | 两个 Space/Vault 不同数据，查询/索引/关系互不串 | 正向/负向 | 所有查询带 space/ACL；跨 space 未授权不可见；同 DB 单写者不损坏 | NOT_TESTED |
| R1-17 | 集成 | Proposal 状态机非法转换/重复 approve/重复 commit/旧 content_hash | 负向/幂等 | 非法转换拒绝；重复决定/提交返回既有结果；content_hash 不符拒绝；无二次写入/Revision | NOT_TESTED |
| R1-18 | 负向 | rejected suppression：同变更无新证据不能再次生成 | 负向 | suppression 命中→不生成新 pending；新独立证据/用户显式解除才可 | NOT_TESTED |
| R1-19 | 架构 | `leveler-mindspace` 不在 Runtime/Coding Domain 依赖闭包 | 正向 | `./dev arch` PASS；依赖清单证据 | NOT_TESTED |
| R1-20 | 回归 | legacy 全部基线测试 + enabled=false 不创建 MindSpace Vault/state | 正向/负向 | 基线同名命令全 PASS；无 MindSpace 目录创建；旧行为不变 | NOT_TESTED（legacy 基线单独 PASS） |

## 3. R2 验收（Capture/Dream/调度/审批，设计标准）

| ID | 类型 | 场景 | 预期可观察证据 | 状态 |
| --- | --- | --- | --- | --- |
| R2-01 | 正向 | Turn settled → Space Capture Observation（source=session/turn range） | 持久 observation、job/cursor 状态、失败不破坏 turn；无 Vault 直接写入 | NOT_TESTED |
| R2-02 | 恢复 | Capture worker 崩溃/lease 过期/取消/重启 | 不重复/不丢失；attempt/cursor 语义与 legacy 共用引擎测试；取消释放可恢复 | NOT_TESTED |
| R2-03 | 正向 | Dream claim Observations + 相关 Node 上下文 → 模型输出 Proposal（非 Vault 写） | Proposal 持久、证据校验通过、base targets 正确、无 secret；低风险 policy auto-approve，高风险 pending | NOT_TESTED |
| R2-04 | 负向 | 模型伪造证据/越界路径/未知字段/超大输出 | 拒绝/截断按契约；不落库为已批准；不写 Vault；错误可见 | NOT_TESTED |
| R2-05 | 正向 | 自动 Approved → Commit Authority 写 Vault → Revision → 归档消费 Observation | Revision/Vault/state/index 一致；proposal applied；审计 actor 正确 | NOT_TESTED |
| R2-06 | 并发 | 审批并发（双击/两客户端同时 approve/reject）与提交并发 | 一个有效结果；幂等；同 scope 单写者；无双重 Revision/文件写 | NOT_TESTED |
| R2-07 | 故障 | 提交在 intent/交换/状态写入间崩溃 | 按 R1 收敛；Proposal 不假成功；approved/冲突正确；无未知重放 | NOT_TESTED |
| R2-08 | 正向/负向 | 拒绝 Proposal 后 Dream 再触发 | 同 suppression 不重复生成；新证据可重新生成；拒绝理由可审阅 | NOT_TESTED |
| R2-09 | 调度 | Task/Goal 结束触发 + 约 3 分钟空闲触发 + 每日维护 + 每周健康 | 使用可注入时钟验证；合并触发/不重复 snapshot；不打断运行 Turn/Goal；无模态 | NOT_TESTED |
| R2-10 | 恢复 | 进程关闭跨过多个调度周期后重启 | 从持久游标补偿应做工作，有界、单 worker、不无限回溯；不假设后台仍在运行 | NOT_TESTED |
| R2-11 | 隔离/路由 | legacy 与 MindSpace 同时配置但只路由一个后端 | 单一注入/Capture；无重复注入网页/双写；暂停/off 不捕获不注入；路由冲突报错 | NOT_TESTED |
| R2-12 | 负向 | 模型/file tool 尝试直接写受管 Vault | 工具被拒/引导提案；无绕过 Commit Authority 的文件修改/Revision | NOT_TESTED |
| R2-13 | 正向 | 用户直接 `/remember` 等价/创建笔记 | 以 user principal 记录 Revision，无需 Proposal 审批；不触发模型 | NOT_TESTED |
| R2-14 | 负向/恢复 | Capture/Dream Provider 失败/超时/取消 | 任务成功状态不受影响；observation 保留重试/终态；不产生假 Proposal/假成功；模型副作用不重放 | NOT_TESTED |
| R2-15 | 回归 | 真实 Coding Agent turn（legacy 默认开启时） | 旧 Memory 行为/测试不变；MindSpace 未启用不创建 Vault/state、不改变 prompt/tool | NOT_TESTED |

## 4. R3 验收（Desktop/TUI/协议，设计标准）

| ID | 类型 | 场景 | 预期可观察证据 | 状态 |
| --- | --- | --- | --- | --- |
| R3-01 | 正向 | TUI `/memory` MindSpace 模式提案列表/详情/diff/来源证据 | 展示来自 runtime 投影；批准/拒绝/暂缓发送 typed commands 并收到 settled 结果 | NOT_TESTED |
| R3-02 | 正向 | Desktop 一级「知识空间」入口与提案审核 | 页面只通过协议；列表/详情/diff/动作正确；刷新/重连恢复；无独立客户端状态机 | NOT_TESTED |
| R3-03 | 负向 | 运行中 Turn/Goal 不被打断；无模态弹窗 | 无模态；仅非阻塞计数/提示；操作等待/队列按规则；不污染运行对话 | NOT_TESTED |
| R3-04 | 并发/安全 | 过期详情审批（expected_content_hash 不匹配）/无权限 principal | UI 收到明确拒绝/冲突，不显示已批准；不泄露无权 Space 内容 | NOT_TESTED |
| R3-05 | 交互 | 用户通过 Desktop 编辑节点/创建笔记 | 经 typed command→Commit Authority；用户无需审批；Revision 可追溯；外部编辑无覆盖 | NOT_TESTED |
| R3-06 | 故障/UI | 连接断开、action 超时、重连、重复事件 | 超时仅显示 unknown 不声称成功/不盲重发；重连重新 query 恢复；重复答案不产生第二结果 | NOT_TESTED |
| R3-07 | 负向 | 客户端/模型伪造审批、路径/space_id/hash 参数 | bridge allowlist/runtime 校验拒绝；不因客户端名称/描述获得权限 | NOT_TESTED |
| R3-08 | UI 边界 | 窄宽/长内容/空/错误/禁用/键盘/焦点/溢出 | TUI/Desktop 布局与交互符合 UI 矩阵（手动/自动化像素/行为按项目规则） | NOT_TESTED |

## 5. R4 验收（文件/来源/搜索/图谱/维护，设计标准）

| ID | 类型 | 场景 | 预期可观察证据 | 状态 |
| --- | --- | --- | --- | --- |
| R4-01 | 正向 | 托管 PDF/DOCX/TXT/图片并创建 Source（页/字符/哈希/artefact） | 文件原样在 Vault；hash 校验；Source 引用可读；节点引用可追溯 | NOT_TESTED |
| R4-02 | 负向/安全 | 未授权敏感文件/超大/损坏/扫描 PDF/不支持格式 | 不自动扫描全盘；不发送敏感到云模型；明确拒绝/unknown；不伪造读取成功 | NOT_TESTED |
| R4-03 | 正向 | CJK/中英混合全文检索与证据摘要召回 | FTS/检索命中中文子串与中英混合；结果带节点/版本/证据等级；有界 | NOT_TESTED |
| R4-04 | 正向 | Graph API：Wikilink 派生图 vs typed 语义图、方向、反标签、跨 Space 权限 | 两种边分开；未授权目标不出现；深度/数量上限生效 | NOT_TESTED |
| R4-05 | 负向/一致性 | 断链/悬空关系/重复 ID/孤立/过期/未验证项健康检查 | 每周/手动报告准确分类，不自动高风险修复；计数与实际 state/Vault 一致 | NOT_TESTED |
| R4-06 | 故障 | Vault 文件/附件/revision blob 损坏或缺失 | 健康报告明确；备份/恢复流程可恢复；不覆盖/不伪造 | NOT_TESTED |
| R4-07 | 维护 | 每日增量维护、GC、冲突临时文件清理 | 幂等有界；不误删未消费观察/审计/活跃版本；失败可见 | NOT_TESTED |

## 6. R5 验收（云端预留/性能/切换/发布，设计标准）

| ID | 类型 | 场景 | 预期可观察证据 | 状态 |
| --- | --- | --- | --- | --- |
| R5-01 | 性能 | 1,000 / 10,000 节点检索/图谱/Reconcile/重建 | 有界时间/内存；基准数据记录；无退化；分页/截断显式 | NOT_TESTED |
| R5-02 | 多租户契约 | 两 tenant/space 同库/多用户适配器模拟 | 查询/索引/图/计数绝不跨租户；ACL 每次检查；跨 Space 发布显式授权 | NOT_TESTED |
| R5-03 | 租约/fencing | 多 Worker 并行、暂停/慢 Worker 晚到提交、租约回收 | 单写者/fencing 拒绝旧 epoch；崩溃后恢复幂等；未知副作用不重放 | NOT_TESTED |
| R5-04 | 多设备同步 | 两设备离线编辑/文件同步/冲突/删除/遗忘传播 | 不静默 last-write-wins；冲突成为可审查事实；旧设备不复活遗忘内容；索引重建 | NOT_TESTED |
| R5-05 | 切换/回滚 | per-workspace 从 legacy 切 MindSpace、关闭回滚 | 切后单后端无重复注入/双写；回滚旧数据完整；用户旧记忆只读备份；缺口如实说明 | NOT_TESTED |
| R5-06 | 发布 | release gate（build/fmt/clippy/测试/dogfood/外部实验） | 项目定义 gate 真实通过；未验证项明确 | NOT_TESTED |

## 7. 必测场景对照（任务要求 12 项）

| 要求场景 | 对应用例 | 当前状态 |
| --- | --- | --- |
| 人工编辑与 AI 同时写入 | R1-05, R2-07, R2-12 | NOT_TESTED（设计） |
| 100 文件增删改移动 | R1-14 | NOT_TESTED（设计） |
| 重复节点与断链 | R1-08, R1-09 | NOT_TESTED（设计） |
| 批处理失败恢复 | R2-02, R2-07, R2-14 | NOT_TESTED（设计） |
| 审批并发冲突 | R1-17, R2-06 | NOT_TESTED（设计） |
| 删除后重新采集 | R1-13, R2-08 | NOT_TESTED（设计） |
| Workspace Identity 冲突 | R1-16, R2-11, R5-05 | NOT_TESTED（设计，legacy 现有身份冲突测试见基线） |
| 敏感数据隔离 | R1-12, R2-12, R4-02, R5-02 | NOT_TESTED（设计） |
| Graph 和 Index 一致性 | R1-11, R4-04, R4-05 | NOT_TESTED（设计） |
| 真实 Provider 召回 | R4-03（+后续真实 Provider dogfood） | NOT_TESTED（R0 未调用真实 Provider） |
| 不影响原 Coding Agent | R1-20, R2-15 | legacy 基线 PASS；MindSpace 启用后行为 NOT_TESTED（设计） |
| 千级和万级节点性能 | R1-15, R5-01 | NOT_TESTED（设计） |

## 8. 证据记录规范（后续各轮）

- 每条 PASS 必须附命令、工作目录/Commit、时间、临时 HOME 路径（不记录用户真实数据）、原始日志/JSON；失败区分产品/测试/环境/网络/证据采集。
- 拒绝/未知/部分成功保留原证据，不把“没有失败”当“已验证成功”。
- 真实 Provider 测试需独立最小提示/临时数据，禁止读取/复制用户真实 MindSpace/Memory 来构造验收。
