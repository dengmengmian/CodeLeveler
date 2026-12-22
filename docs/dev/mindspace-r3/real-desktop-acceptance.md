# Real Desktop Acceptance

所有运行均使用隔离临时 `LEVELER_HOME` / Vault / workspace / Electron profile；未读取或写入用户真实 MindSpace Vault，也未替换本机安装。真实 Provider 通过 `api_key_env = "DEEPSEEK_API_KEY"` 解析，日志/证据不含密钥值。

## 1. 真实 Provider Desktop 验收（最终候选）

脚本：`products/codeleveler/desktop/scripts/r3-mindspace-real.mjs`
证据：`evidence/desktop-real/r3-real-evidence.json`、`evidence/desktop-real-run-final.log`、截图 `r3-real-*.png`

执行步骤与观测：

1. `mindspace init` 在隔离 HOME 创建 Space `R3 Real Space`，配置 `[mindspace]` enabled + 显式 space_id。
2. 启动真实 Electron Desktop + Desktop bridge + Runtime；创建 workspace 会话。
3. 打开一级「知识空间」，宿主 `query_mind_space` 返回真实状态（`mindspace` 后端、english 布局、zh 输出语言、Vault 路径、Watcher 运行中），UI 显示 Space 名。
4. 在 Notes 新建 `00-Inbox/r3-manual-note.md`，编辑为第二版，查看历史版本并恢复旧版本：Vault 文件字节均与 UI 一致（3 个修订）。
5. 向同一会话提交中文 Coding Task 事实（含随机代号 `ZEPHYR-...` 与验收入口命令）并等待真实模型回答；随后提交英文事实（含 `ORBIT-...`）。Capture 真实落盘 Observation，Dream/Organizer 经真实模型生成 Proposal（`create_node`）。
6. 打开审批中心→全部：真实提案出现；点击详情看到原始 Observation 证据、`evidence: claimed` 可信等级、目标预览与确定性 Diff；Pending 提案在 UI 点击批准，再点击提交应用。
7. 权威观测：Vault 中真实产生中文文件 `01-Projects/R3真实验收代号与验收入口.md` 与英文文件 `01-Projects/R3发布验收-ORBIT-...md`，均含对应随机代号；批准/提交结果来自运行时事件，不是 UI 假成功。
8. Notes 搜索中文代号命中笔记，打开后 Markdown 预览包含代号与来源/证据；Graph 展示 4 个真实节点并可选择查看关联。
9. 设置与健康页显示真实 Watcher/索引/策略关闭/布局计划信息。
10. 新建无历史 Session，询问中文与英文 R3 验收代号：真实模型回答同时包含两个代号（证明 recall 读取了刚提交的 MindSpace Node/Source）；确认隔离 HOME 下 `memory/` 零文件（无 Legacy/MindSpace 双写）。
11. 重新加载 renderer 并重新打开原会话，知识空间仍显示 Space 与手工笔记（持久化）。

最终证据结果（`r3-real-evidence.json`）：`passed: true`，`zh_turn_status/en_turn_status = 已回答`，两份提案 detail `has_evidence/has_diff = true`，提交路径与内容长度非零，`recall_answer_contains_zh/en = true`，`legacy_memory_files = 0`，`reload_persistence = true`，`page_errors = []`。

## 2. Desktop 确定性完整验收（最终候选）

脚本：`products/codeleveler/desktop/scripts/r3-knowledge-fixture.mjs`
证据：`evidence/fixture-desktop/r3-fixture-evidence.json` + 截图

真实 Electron + bridge + runtime + test-only SSE provider；覆盖：

- 总览/状态与 Space 展示
- 新建笔记→编辑保存→历史读取→恢复旧版本→Vault 字节核对
- 外部编辑 Vault 后保存：冲突面板并排展示本地草稿与 `EXTERNAL_EDIT` 服务器内容，Vault 保留外部编辑（不覆盖），重新加载服务器版本恢复一致
- 搜索（服务端 index）命中并打开
- 创建两篇带 Wikilink 的笔记→图谱真实解析出 `kg-edge-wikilink`→Wikilink 过滤仅保留该边→节点选择显示关联
- 设置页健康/布局计划/策略显式开关确认与关闭/布局迁移应用成功
- `/remember` 路由到 MindSpace（Vault 出现含 token 的笔记；`memory/` 零文件）
- renderer 重载并重新打开会话/知识空间持久
- **真实 runtime SIGKILL**：自动拉起新 runtime pid 后刷新知识空间仍读取到 Space 与笔记
- **真实 Desktop bridge SIGKILL**：连接横幅出现→自动恢复→刷新知识空间重新查询成功

最终结果：`passed: true`，`page_errors: []`。

## 3. Attention / 审批冲突确定性验收（最终候选）

脚本：`products/codeleveler/desktop/scripts/r3-attention-desktop.mjs`
证据：`evidence/attention-desktop/attention-evidence.json`、`approval-conflict.png`

- 真实 Desktop 中运行 fixture tool-call provider 的 Capture→Dream：Organizer 返回 `no_op + defer + conflict + create_new`。
- 待处理页仅出现 2 个事项（no_op 排除）；详情展示原始 Observation 证据。
- Conflict issue：忽略→已忽略筛选可见→重新打开→回到待处理。
- Defer issue：暂缓→已暂缓可见→重新打开→重新评估（第二次 Organizer no_op）→自动 resolved。
- 审批中心：create_new 提案（Inbox low_auto 策略自动批准待应用）→详情含证据/Diff→外部写入人工文件模拟人工版本→提交报告 Conflicted 且 Vault 人工字节保持不变→UI 显示“保留人工版本/重新创建受控提案/放弃建议”动作→点击保留人工版本显示未覆盖提示。
- renderer 重载后过滤查询：已解决 issue 与 Conflicted 提案状态均持久。
- 最终结果：`passed: true`。

## 4. 真实 Provider R2 既有闭环（最终候选）

证据：`evidence/real-provider-r2-legacy.log`（早期通过记录）、`evidence/real-provider-r2-legacy-final-retry.log`（最终候选通过）；首次最终候选重跑失败记录见 `evidence/real-provider-r2-legacy-final.log` 及 `real-provider-acceptance.md` 披露
命令：`cargo test -p leveler-app --test mindspace_real_provider -- --ignored --nocapture --test-threads=1`
结果：1 passed（真实 DeepSeek 模型；Capture→Dream→Proposal→approve/commit→Vault 中文文件名→跨 Session recall；未创建 legacy memory）。

## 5. 说明

- 真实 Provider 的内容和文件名随模型输出变化；证据记录的是实际生成结果。
- 未做 Windows/Linux 真实 Desktop 验收。
- 历史失败截图 `r3-real-failure.png`（早期真实运行中证据等级断言过窄的测试问题）已保留，未删除。
