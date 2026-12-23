# 真实 Provider 验收（GLM 主 + DeepSeek 次）

模型：主 `taotoken/glm-5.3-taotoken`（`api_key_env=TAOTOKEN_API_KEY`，reasoning_effort=max，未输出/落盘密钥）；次 `deepseek/deepseek-v4.1-flash-1214`（`api_key_env=DEEPSEEK_API_KEY`，经隔离 env 提供，不打印）。全部最终证据来自最终候选 `1.0.30 (f564963bb263)` SHA `82c71f…`（除标记的旧基线对比/源码级回归套件）。未用 Mock Provider 冒充真实模型（Desktop 环境/冲突 UI 脚本使用 test-only 本地 SSE provider，仅验证 UI 管理，不纳入真实模型矩阵）；未修改 prompt 强行 tool 调用；未删除失败样本。

## 1. 环境切换契约试验（改前/改后，同模型/任务）

见 [tool-contract.md](tool-contract.md) 与 `evidence/provider/contract-environment-before-after.json`：
- 改前 3 独立 trial：2/3 出现 `environment` 传给 `browser_act` 的 schema 错误；3/3 业务成功；wall 25.66/30.22/32.85s；tokens in 102,836/96,250/120,670；cached 90,624/85,568/106,304；out 797/1067/761；reason 162/452/129。
- 改后（最终候选）3 独立 trial：**0 schema/tool error**；`env_act=0`；业务成功 alpha/beta 各 1 次；wall 28.94/18.59/19.24s；tokens in 94,592/94,080/93,797；cached 83,456/82,624/82,560；out 620/554/497；reason 50/70/56；2 launches/trial、peak 24、0 残留。

## 2. 多 Agent 与恢复

见 [multi-agent-validation.md](multi-agent-validation.md)、[session-resume.md](session-resume.md)：
- MA01–MA10 GLM 全 PASS（含 3 类父/子/并发/环境/冲突/崩溃/取消/断开/多轮）；MA05 取消后另一子继续；MA09 断连后台继续；
- T06 + RESUME_2 + RESUME_3 3 个独立跨进程恢复样本 PASS；
- 持久登录/多账号种子：Personal/Business/Expired/Draft/Resume 等 profile 通过真实 Provider 登录后跨进程复用；T02/T03/T04 读 orders 验证 3/125/300/LOGIN REQUIRED；未登出/过期不泄漏订单。

## 3. 业务 T01–T10

见 [business-validation.md](business-validation.md) 与 `evidence/business/business-acceptance.json`：GLM 完成 T01–T10（T08 由 Server T08/MA07 故障恢复覆盖），False Completion 0（T10 诚实报告 server UPLOAD UNSUPPORTED，无伪造；raw CDP 观察见 risks）。表内记录 wall/BCT/Closeout（仅可观测服务端请求/变更的样本给 BCT；只读/多步无单点 mutation 标 unknown）。

## 4. DeepSeek 第二 Provider

`evidence/provider/deepseek-matrix.json`：4/4 全 PASS、0 tool error、业务验证：
| 样本 | 内容 | wall | 结果 |
| --- | --- | --- | --- |
| DS_ENV_1 | 两持久环境 page-a/page-b 填表保存，3x contract trial 任务 | 28.72s | alpha/beta 各 1 次；env_act=0；2 launches |
| DS_ENV_2 | 同上独立 trial | 27.91s | 同上 |
| DS_T05 | Shop 搜索/筛选/翻页/详情/改 Note/Save/复读 | 35.66s | item6 note `ds-approved-r4`；note POST=1 |
| DS_MA | 两子 Agent 并发 form/page-b 保存 | 30.22s | 两值各 1 次；2 子；2 launches |
- 另 DeepSeek 单样本 `deepseek-r4` 表单 15.655s/7 calls/0 error/1 save；用于初始可行性验证（非最终矩阵，不混入最终统计）。

## 5. 统计与边界

- 样本量为工程验收（非显著性研究）；同任务 Provider/网络波动存在；wall 与 token 数值来自各自 CLI JSONL/usage 事件（input/cached/fresh=in-cached/out/reason），父/子分列口径不混算。
- False Completion 定义：模型最终声明与独立服务端保存/状态/文件/进程证据不符；所有最终样本 = 0（负向/冲突/不支持样本如实报告，见各表）。
- 未测试真实外部网站登录/MFA/CAPTCHA、真实个人账号/凭据；不读取真实 Cookie/Profile；Safari/Windows/Linux 真机不在 Provider 范围。
