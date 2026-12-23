# R4.1 边界、未验证项与 R5 就绪说明

## 1. 本轮明确做的 / 不做的

已做：模型原生视觉 OCR、图片理解、扫描 PDF 逐页视觉 OCR、文本层优先路由、明确授权、预算、取消/恢复、真实用量/成本估算、单一索引/Recall/Organizer/Forget 接入、Desktop/CLI/TUI 产品入口、真实 Provider + 真实 Desktop/TUI 验收。

明确不做（按任务约束）：不迁移旧记忆；不替代 `/opt/homebrew/bin/leveler`；不 push/tag/release；不进入 R5；不重构 Capture/Dream/Organizer/Proposal/Commit Authority；不新增传统 OCR 引擎、Vision Provider 注册中心、独立 API Key/路由、OCR 服务、第二知识库/搜索真源；不改变 FullAccess Shell 行为；不新增 Vault Shell 拦截或 Runtime sandbox；不做 R5 Organizer token 优化。

## 2. 已关闭的 R4 遗留（视觉数据路径）

- R4 的图片/扫描 PDF 只有 `metadata_only`/`text_unavailable` 明确限制；R4.1 通过视觉模型提供显式选择的 OCR/理解结果，并保留 R4 的“不伪造理解”原则（无模型/无授权/失败时不生成结果）。
- R4 的 AssetJob/Import Journal 语义扩展为同一 `state.sqlite` 的 `asset_visual_analyses` 持久日志，没有引入第二任务引擎。
- R4 文本层 PDF 提取与页面 grounding 保留；扫描页不再只有“无文本”终态，可在授权后生成 model-derived 文本。

## 3. 已知限制 / 未验证项（诚实边界）

| 项 | 说明 |
| --- | --- |
| 真实 Provider 矩阵 | 仅用本机 DeepSeek OpenAI-compatible 视觉路由完成真实验收；Anthropic Messages 图片块编码由既有协议测试覆盖，未用真实 Anthropic key 实测；`MODEL_VISION_TRANSPORT_UNAVAILABLE` 分支有实现与规划校验，但没有可构造的真实当前协议/网关反例实测 |
| 真实复杂图像样本 | 真实验收 fixture 为中文文本页/扫描 PDF；UI 截图、流程图、架构图、表格、图表由同一输出 Schema 和提示约束支持，但未用真实复杂图样逐类验收；模型对复杂图表的识别质量取决于 Provider/模型 |
| 原生 PDF 多模态输入 | 未发送 PDF 原始文件给模型；统一走“PDF 页 → PNG → 图片块”的渲染路径，符合任务优先路径，但模型无法看到 PDF 链接/矢量交互等未渲染信息 |
| 大文件/预算压力 | 页数默认 20/硬 200、上传 32MiB、token 200k 已在规划/执行前检查并有单元/集成测试；未用超大真实 PDF 或 32MiB 级图片做真实长时间压力验收 |
| 崩溃恢复真机 | 恢复状态机（Running+dispatched → UnknownRemoteResult、Running+未派发 → Interrupted、重启继续）由确定性测试覆盖；未做真实 daemon 进程 SIGKILL 中途强杀的真机验收 |
| Prompt Injection | 机制：图片内容标记为不可信数据、单工具无副作用、Schema 拒绝额外身份字段、权限不扩大；未做对抗性真实注入图像样本验收 |
| Desktop 跨平台/打包 | 真实 Electron 验收在 macOS 源码模式；Windows/Linux Desktop、打包版与可视像素 diff 未验收；新增的“以笔记确认/修正”按钮通过现有 `create_mind_space_note` 复用编辑流程，未补真实 Electron 点击回归（语法/策略检查通过） |
| 计费对账 | Usage 来自真实 Provider 响应，成本按配置价格估算；未与 Provider 账单逐笔对账，不宣称账单一致 |
| 模型派生人工确认 | 模型输出永远是 `claimed`/`model_derived`，不会自动标为 `verified`；手动修正走“以笔记确认/修正”新建笔记及既有编辑/修订/提案流程，不修改分析行或原件；没有独立的逐 chunk 校正状态机 |
| 索引失败重同步 | 代码路径支持 `resync_visual_asset_index` 与启动恢复；常规成功与失败路径有测试，未做大规模索引损坏 + 视觉恢复并发真机演练 |
| 真实私有数据 | 全程未读取用户真实私有资料；fixtures 自建 |

## 4. R5 就绪判断

R4.1 交付了可供后续组织器/问答消费的、带来源/页码/模型派生标记的统一视觉证据块与授权/成本/取消/恢复状态，不改变 R5 的职责边界。是否进入 R5（Organizer token 优化等）需另行立项授权；本轮未开始任何 R5 改动。
