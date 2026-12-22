# R1-B 真实 Provider 验收

Provider/Model：`taotoken/glm-5.3-taotoken`；候选二进制：`target/release/leveler` `1.0.30 (0af443adb498)`，SHA-256 `c796895a06b921ccd8e5f792b5123e58cdd02e4d817818cd7a8f21ce90701e30`。隔离临时 `LEVELER_HOME`/HOME/workspace/fixture；不输出凭据或原始配置。单样本用于行为验证，不作统计显著结论。

## 1. 真正零配置 E2E

- 配置：无 `[browser]`，无自定义 executable，无 PATH wrapper，无候选注入；`PATH=/usr/bin:/bin:/usr/sbin:/sbin`；OS 发现真实 CFT（自动默认）。
- Session：`7e0effe1-eb5b-40a7-bd0b-fb36098a5ca8`。
- 初始 capability：browser `available=true, permitted=true, exposed=false`；模型 `capability(enable browser)` 后 13 tools（新增 3 browser tools），loaded schema tokens 886。所有 browser 结果带 `[EXTERNAL DATA — source_class=browser authority_class=untrusted_data]`。
- 工具调用（7 calls, 0 errors）：capability enable → browser_tab navigate `/form` → snapshot → browser_act fill Name `ada` → select Role `admin` → click `Submit` → snapshot `/submit`。
- 最终页面：`submitted: ada as admin`；服务端记录：`POST /submit` raw `name=ada&role=admin`；业务完成，False Completion=0，无效重试=0。
- 指标：requests 7；input 56,757 / cached 53,658 / output 418 / reasoning 104；wall 15.97s；BCT 12.94s；SCT 15.61s；closeout 2.67s；工具耗时首次 navigate 484ms，后续 2–9ms；结束后 0 Chrome/safarifdriver 进程。

## 2. 真实默认选择失败场景

- 配置：隔离 `[browser] default="edge"`（Edge 真实未安装），无 wrapper/注入；其他支持候选真实存在（Chrome for Testing）。
- Session：`68a7b989-90cd-4480-8fe9-9fac4c1e72a5`。
- 初始 capability：browser 仍 `available=true, permitted=true`；enable 成功。
- Step 1 默认 navigate 不带 browser：工具失败（1 error），准确错误：
  `browser backend unavailable: edge is configured as [browser].default, and not installed on this machine; candidates: supported: safari (Safari, requires Remote Automation), chrome (Google Chrome for Testing); discovered: ego lite [unsupported: ...], Firefox [unsupported: ...]`
  模型未自动回退/替换。
- Step 2 显式 `browser=chrome` navigate + fill `ada` + select `admin` + click Submit：成功，页面 `submitted: ada as admin`；服务端记录 `name=ada&role=admin`；0 其他错误；结束后 0 残留。
- 指标：8 calls；wall 20.05s；BCT 17.17s；SCT 19.68s；closeout 2.51s；tokens input 67,216 / cached 61,572 / output 905 / reasoning 340；工具耗时默认失败 23ms、显式 chrome navigate 543ms。

## 3. 说明

- 其他已有 Session 不受影响：Browser 层单元测试验证 live session 在刷新/默认失败/冲突路径下保持；真实任务中默认失败未关闭/替换任何 live 浏览器（默认调用在无 live 时先失败；显式调用才启动）。
- 真实 Desktop 设置页使用 test-only SSE provider（不调用真实 Provider），避免与 Provider 验收耦合；真实 Provider 验收使用真实 `taotoken`。
- 未宣称真实模型稳定性/性能统计结论；仅证明真实链路行为与明显回归观察。