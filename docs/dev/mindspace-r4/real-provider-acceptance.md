# Real Provider Acceptance（R4）

## 1. 配置与隔离

- 真实 Provider：使用环境变量 `DEEPSEEK_API_KEY`（测试/脚本不读取、不打印其值），OpenAI-compatible base_url `https://taotoken.net/api/v1`，模型 `deepseek/deepseek-flash`；`capabilities.vision = false`。
- 独立临时 HOME、Vault、state、workspace；不接触用户真实 Vault/记忆，不读取真实私有文档。测试资料为 R4 fixtures 生成的合成 PDF（`manual-zh.pdf`，中文真实文本层 PDF）。
- 不将资料自动上传 Provider：只有显式启动“资料知识提案”才调用模型，传入有界 Observation 片段；凭据样式片段在请求前拒绝。

## 2. Rust 真实 Provider 集成测试

`products/codeleveler/leveler-app/tests/mindspace_assets_real_provider.rs`（`cargo test -p leveler-app --test mindspace_assets_real_provider -- --ignored --nocapture`）：

| 阶段 | 观察结果 |
| --- | --- |
| 导入真实 PDF | `ast_01maf0rj3t4ddzkgdc91mf60h9`，parsed，2 页 grounded chunks |
| 真实 Organizer | `prop_01maf0rp5bgajharv5gcjs4acq`，`origin.actor=organizer`，`model=deepseek/deepseek-flash`，`risk=RequiresApproval`，source_ids 2 个真实 Source，evidence_observation_ids 2 个宿主 Observation，Content Hash `bbc7cc5aca162366c626cc62dab480817308c1c327a69e3de0252d5c0822312d` |
| 审批 + Commit | 用户 approve 后 `Applied`；`rev_01maf0rp5g71n9pfw0z28wcrgx`；Vault 生成 `04-Resources/R4真实验收手册摘录.md`（含第 1 页/第 2 页摘录） |
| 真实 recall 新 Session | 回答 “`ALPHA_R4_PDF 出现在第 1 页`”，并列出 asset_id/kind/availability=verified/page=1/source_id/chunk_id/Node/Revision，不编造 ID/页码 |
| 结果 | PASS（1 passed, 0 failed），日志 `evidence/real-provider-r4.log` |

> 说明：上述首次运行记录在补充 usage 打印前完成；补丁后重跑的 usage/成本数据见 `performance-and-cost.md` 与 `evidence/real-provider-r4-usage.log`。

## 3. 真实 Electron + 真实 Provider 验收

`products/codeleveler/desktop/scripts/r4-mindspace-real.mjs`（`evidence/desktop-real-run.log`、`evidence/desktop-real/r4-real-evidence.json` + 截图）：

- 真实 Runtime bridge + 真实 Electron renderer + 隔离 HOME/Vault；调用真实 DeepSeek Provider 完成资源导入、解析/预览、生成资料知识提案、审批/提交、证据跳转与搜索、真实新 Session Recall、reload 持久化。
- 结果：`passed=true`；`proposal_attempt_1 = 资料知识提案：Organizer created 1 proposal(s) with document source lineage.`
- 提交文件 `04-Resources/部署与回滚手册摘录.md`；证据跳转高亮 `page=1`；搜索命中 `page=1`；新 Session 回答包含 “第 1 页” 与真实来源；`legacy_memory_files=0`；`page_errors=[]`。

## 4. 边界与未验项

- 真实 Provider 只验证“资料证据→Organizer Proposal→审批提交→检索/Recall”链路；未声称模型具备图片/OCR 理解。
- 真实 provider 返回文本含展示层路径（隔离测试 HOME），未暴露 API Key；证据文件不含密钥。
- 不同模型/Provider 的格式兼容性由协议层既有能力协商；本轮真实外部验收采用配置中的 DeepSeek 模型。
