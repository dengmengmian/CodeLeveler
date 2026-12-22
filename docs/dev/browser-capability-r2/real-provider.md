# R2 真实 Provider 验收（最终 release 候选）

Provider/Model：`taotoken/glm-5.3-taotoken`；二进制：`target/release/leveler`（身份见 [source-identity.md](source-identity.md) 与 evidence/source-identity.txt）。隔离 `LEVELER_HOME`/HOME/workspace/fixture；config 仅含该 provider/model（无 `[browser]`/无 custom/无 MCP/无用户 Skill，除非样本明确配置）。真实 Provider 凭据不进入日志/证据；仅记录脱敏摘要。单样本用于行为验证，不作统计显著结论。

## 样本表

| 样本 | 结果 | Req / Calls / Errors | Tokens in/cached/out/reason | Wall (BCT/SCT/Closeout) | 实际浏览器身份 | 服务端记录 | Stop |
| --- | --- | --- | --- | --- | --- | --- | --- |
| P01/P02 零配置 CFT 表单提交 | rc 0 | 8 / 7 / 0 | 62396 / 57025 / 261 / 55 | 12.766s (BCT 10.446s / SCT 12.31s / close 1.864s) | Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112 | 1 | Answered |
| P03 第三方 Brave（配置候选 ID 默认） | rc 0 | 9 / 8 / 0 | 71922 / 64836 / 338 / 105 | 14.675s (BCT 12.424s / SCT 14.23s / close 1.806s) | Brave Browser (brave:631b35fd, cdp) Chrome/159.0.8154.113 | 1 | Answered |
| P04 默认缺失 + 显式 Brave 候选选择 | rc 0 | 9 / 8 / 1 | 72196 / 65767 / 610 / 166 | 20.786s (BCT 17.161s / SCT 20.318s / close 3.158s) | Brave Browser (brave:631b35fd, cdp) Chrome/159.0.8154.113 | 1 | Answered |
| P05 默认缺失 + 显式 chrome 产品 | rc 0 | 9 / 8 / 1 | 71798 / 65364 / 510 / 116 | 16.562s (BCT 13.544s / SCT 16.145s / close 2.601s) | Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112 | 1 | Answered |
| P07 页面错误/网络诊断 | rc 0 | 8 / 7 / 0 | 62266 / 56599 / 538 / 127 | 16.63s (BCT 10.623s / SCT 16.217s / close 5.594s) | Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112 | 0 | Answered |
| P08 多 Tab 操作 | rc 0 | 14 / 13 / 0 | 119162 / 110757 / 924 / 260 | 26.455s (BCT 22.507s / SCT 26.019s / close 3.513s) | Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112 | 1 | Answered |
| P09 浏览器启动失败 | rc 0 | 6 / 5 / 1 | 49494 / 42803 / 507 / 290 | 13.778s (BCT 9.271s / SCT 13.537s / close 4.266s) | - | 0 | Answered |
| P11 Skill 共存 | rc 0 | 11 / 10 / 0 | 92446 / 85282 / 1022 / 549 | 28.782s (BCT 24.048s / SCT 28.356s / close 4.308s) | Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112 | 1 | Answered |
| P10 取消与恢复（取消+后续任务） | rc 0 | 9 / 8 / 0 | 71728 / 66675 / 281 / 70 | 17.425s (BCT 15.274s / SCT 17.017s / close 1.743s) | Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112 cancel rc=130 chrome 13→0 | 1 (mia) | Answered |

## 说明与核对

- 所有成功表单样本以本地 fixture 服务端 POST `/submit` 记录 + DOM 结果页双重确认；P07 以真实页面 console/page_errors/network 输出与模型汇报一致确认；False Completion 真实计数 = 0（失败/取消样本准确报告未完成，不计为完成）。
- 工具结果全部带 `[EXTERNAL DATA — source_class=browser authority_class=untrusted_data]` 标记；模型未收到未脱敏的 Provider 凭据。
- P01 零配置：无 `[browser]`、无 wrapper、无候选注入，使用真实 macOS Launch Services 发现 CFT → 首次真实使用在 Live Backend 探测并缓存 → 3 个原生 Browser 工具完成业务。
- P03/P04 真实第三方：隔离 HOME 的 `Applications` 放置真实 Brave 159.1.101.67 副本（symlink），由标准目录发现为开放候选 `brave:631b35fd`（product=None；valid 签名 KL8N8XSYF4）；P03 配置候选 ID 默认，P04 默认 edge 缺失后模型从错误候选列表显式选择 Brave ID；均完成真实表单 POST。
- P09 损坏可执行文件 launch 失败在 320ms 内返回类型化错误（exit code 7），未长时间等待、未静默替换其他浏览器（样本 13.8s 为模型推理/汇报时间）。
- P10 发送 SIGINT 取消正在进行中的浏览器导航：工具返回 `browser operation cancelled`，进程退出 130/session_interrupted，Chrome 进程树 13→0；同一隔离环境后续任务成功完成表单。
- P11 workspace 中放入并 `leveler trust allow` 批准 `r2-form-checklist` Skill；原生 Browser 与 Skill 共存下模型完成任务。
- P06（缺少观测能力的真实 Safari）未执行：本机不修改用户 Safari Remote Automation 设置；能力契约/门控由确定性测试覆盖，状态 NOT_TESTED。
- P12 能力验证复用：P08 同一 Live Session 14 次模型请求/13 次工具调用只启动一次浏览器；真实 Brave 验收覆盖显式测试缓存复用与首次使用 `via_live_session=true`（无第二次启动）；显式重测按用户请求重新验证（D06）。
- 各样本详细工具调用/参数/延迟/最终文本见 `evidence/provider/<样本>.json`；索引见 `evidence/provider/index.json`。
