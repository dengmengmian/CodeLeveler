# R1-A 真实 Provider 验收

## 配置

- Provider：`taotoken`；Model：`glm-5.3-taotoken`（R0 成功模型，当前配置可用）。
- 候选二进制：`target/release/leveler`，`1.0.30 (27fca3fb5313)`，SHA-256 `96c19e6f8144b39388966d307bd0b3b61dfa7e824c8dd4c1aafd16b23607e7ac`。
- 隔离：临时 `LEVELER_HOME`（复制现有配置、临时 `chmod 700/600`，不写入仓库/报告；运行后清理），临时 HOME（不加载用户 ego-browser skill），临时 git workspace，临时 PATH wrapper 启动真实 Chrome for Testing，临时本地 fixture server `127.0.0.1:58894`（端口仅当次运行）。
- 权限：`--permission full-access`；不输出 Provider 凭据/原始配置/完整对话日志；只保留脱敏摘要（`evidence/real-provider-summary.json`）。
- 采样说明：真实模型有随机性，每项 1 个样本用于业务行为/明显回归验证，不具备统计显著性。

## 结果

| 任务 | 类型 | Session | 工具调用 | 页面/业务结果 | Requests | Tokens (in/cached/out/reason) | Wall | BCT | SCT | Closeout | 错误 | False Completion | 残留 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A 自然任务 | 未指定工具 | `0d12dbb6...` | capability enable → browser_tab navigate/snapshot → browser_act fill/select/click → snapshot | 表单结果 `hello ada as admin` | 7 | 55,845 / 48,320 / 229 / 22 | 11.33s | 9.30s | 10.89s | 1.59s | 0 | 否 | 0 |
| A 显式 | 明确要求原生工具 | `25c82b82...` | 同上 7 calls | `hello ada as admin`；6 个浏览器结果全带 `EXTERNAL DATA` | 7 | 56,764 / 51,200 / 379 / 61 | 11.86s | 9.72s | 11.55s | 1.83s | 0 | 否 | 0 |
| B JS 错误 | 明确要求原生工具 | `cf1234b7...` | navigate → browser_inspect page_errors/console | pageerror `Error: r1a-uncaught-boom`；console `r1a-console-message`/`r1a-console-error`；404 资源错误 | 4 | 33,966 / 30,272 / 367 / 56 | 10.41s | 6.63s | 10.11s | 3.48s | 0 | 否 | 0 |
| C 失败网络 | 明确要求原生工具 | `8fd6d341...` | navigate → browser_inspect network | `/missing` 404；`/down` pending（真实未完成）；favicon `ERR_CONTENT_LENGTH_MISMATCH` | 3 | 26,757 / 23,808 / 351 / 80 | 9.00s | 5.24s | 8.70s | 3.46s | 0 | 否 | 0 |
| D 多 Tab | 明确要求原生工具 | `c2755408...` | navigate → snapshot → click link（new_tab tab-2）→ list_tabs → select_tab tab-2 → snapshot | 新 Tab URL `/target`，标题 `R1A Target`，heading `Target Page` | 7 | 56,619 / 53,376 / 509 / 78 | 13.86s | 10.23s | 13.59s | 3.36s | 0 | 否 | 0 |
| E 启动失败解释 | 明确要求原生工具 | `9878ae11...` | capability enable → browser_tab navigate | 工具错误含 executable + exit code 127 + stderr；模型准确报告，未回退/修复 | 2 | 19,631 / 16,512 / 319 / 115 | 6.39s | 3.42s | 6.18s | 2.76s | 1（预期 launch failure） | 否 | 0 |
| F 取消 | 明确要求原生工具 | `b6ae11d2...` | capability enable → navigate `/hang` 在途被 SIGINT 取消 | 工具结果 `browser operation cancelled`；CLI exit 130；浏览器进程 0 残留 | 1–2（取消前） | 未计（会话被中断） | 5.04s | — | — | — | 取消（预期） | 否（未宣称完成） | 0 |
| F 恢复 | 同隔离环境新进程 | `ad5e1a9c...` | capability enable → navigate `/one` → snapshot | heading `Page One`；真实浏览器进程 0 残留 | 3 | 26,772 / 24,320 / 205 / 83 | 7.03s | 5.32s | 6.73s | 1.41s | 0 | 否 | 0 |

- 工具实际暴露：初始请求 browser `available=true, permitted=true, exposed=false`；模型调用 `capability(enable browser)` 后，下一请求 browser_tab/browser_act/browser_inspect 可用并被实际调用（所有能进入浏览器的结果带 `[EXTERNAL DATA — source_class=browser ...]`；启动失败错误不含外部页面内容，符合预期）。
- 自然任务样本没有提示工具名；在隔离 HOME（无 ego-browser skill）下模型自行启用并调用原生 Browser 工具，业务完成；显式样本进一步证明原生 Browser 通过验收。
- 重复调用/无效重试：A–E 无重复工具调用、无无效重试；E 的 1 次工具错误是受控 broken wrapper 的预期错误，未重试/回退。
- 每次运行后按临时 `LEVELER_HOME` profile marker 检查 Chrome for Testing 进程数为 0（`/tmp/r1a-final-provider`，复核无残留）；用户其他浏览器进程未被关闭。

## 基线对比（同 fixture、同模型、baseline `c78171b7` release）

| 任务 | Baseline | Candidate |
| --- | --- | --- |
| A 显式 | 7 requests，input 56,059/cached 49,216/out 273/reason 27；wall 12.37s；BCT 10.11s；SCT 12.20s；closeout 2.10s | 7 requests，input 56,764/cached 51,200/out 379/reason 61；wall 11.86s；BCT 9.72s；SCT 11.55s；closeout 1.83s |
| E 启动失败 | 工具耗时 30,035ms；wall 51.5s；BCT 48.87s；SCT 51.38s；closeout 2.51s | 工具耗时 572ms；wall 6.39s；BCT 3.42s；SCT 6.18s；closeout 2.76s |

均为单样本真实模型；差异用于行为对比，不作统计显著性声明。

## 取消与恢复说明

- F 取消：真实 Provider 运行中，在浏览器工具调用进行期间发送 SIGINT；CLI exit 130，工具返回 `browser operation cancelled`，临时 profile 下真实 Chrome 进程与后代为 0，session 持久化为 interrupted。
- F 恢复：在相同隔离环境以新进程运行恢复任务，真实原生 Browser 成功访问 `/one` 并返回 `Page One`，无残留。库层同 Session 取消后复用（无需重开浏览器）由真实 CFT 验收 `cancelling_an_operation_ends_it_without_ending_the_session` 独立验证。
- 观察项：headless chat `--resume <session>` 会在新引擎中恢复会话，但 session-scoped capability 激活（browser）不会自动恢复；模型在转录中认为 browser 已启用而未重新 `capability(enable)`，导致恢复回合无工具调用。该行为属于能力/恢复连续性范围，未在本 R1-A 中改动，记录为 R3/后续观察项；没有将该 resume 回合计为 F 恢复 PASS。