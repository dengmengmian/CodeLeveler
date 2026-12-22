# R3 总结报告

结论先行：R3-B/C/D/E 的 **macOS 实现与真实验收完成（PASS）**，最终统一候选来自本地提交 `4f190e137aca`，release SHA-256 `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc`。Windows/Linux 真机与 Safari 自动化能力未在 R3 验证（DEFERRED/NOT_TESTED，R4 范围）；本机未安装独立 Brave/Edge，开放候选通用路径以 CFT 手动候选 + 中性 wrapper 验证，不冒充真实第三方产品。

## 阶段结果

| 阶段 | 状态 | 核心证据 |
| --- | --- | --- |
| R3-B | PASS | `r3b` 6/6 真实 CFT；P01/P02/P03/P04/P05/P15/P17/P20；`r3b-r3d.log` |
| R3-C | PASS | `r3c` 5/5（4 模式、20/10/10 轮、10 轮双 Profile、manual open、临时环境）；Desktop 环境管理 + CLI 11 步；`r3c.log`、`desktop/`、`cli/` |
| R3-D | PASS | `r3d` 5/5（选择恢复、SIGKILL 孤儿守卫、跨进程锁释放）；副作用真实验证；P11–P14、P17、R38；`r3d-side-effect.log`、provider evidence |
| R3-E | PASS（macOS） | 最终候选 21 个 Provider 样本、R01–R46 矩阵、性能、R2/B0 回归、确定性门禁；`final-gates.md` |

## 真实业务结果摘要

- 表单填交（P01/P02/P17/P18/P19/P20）：服务端 POST 恰 1 次 `name=ada` / 对应任务值，页面 `SAVED`。
- 双 Profile 隔离（P03/P06/P07/P09/P20/R38）：acctA/acctB 登录态、Cookie、localStorage、IndexedDB 均在各环境内保留且不互串；正常退出后持久 Cookie 保留、Session Cookie 消失。
- 多 Agent（P04/P05）：父页面 PAGE A 未被 child 的 PAGE B 覆盖；两个子 Agent 并发完成 page-a/page-b 提交；服务端请求/保存两条独立记录；子 Agent 结束后作用域清理。
- ProfileBusy（P10）：已持有 Profile 的 CLI headed 实例保持存活，另一进程 Agent 收到 `not_sent`/busy 并如实报告，0 次页面请求；关闭后可再次打开。
- 取消/未知结果（P12/P13）：取消后终端 `turn_cancelled`，工具结果 `outcome: unknown`，服务端 mutation=1；后续消息继续成功。浏览器在提交中被 SIGKILL 后，后续显式查询确认 mutation=1，无重复 POST；不自动重放。
- 失败/负向（P16）：损坏浏览器 exit 7，0 次页面请求，模型准确报告启动失败，无 False Completion。

## 工程修复

- 新增/改造文件见 [implementation.md](implementation.md)；本轮验收期间修复两项真实问题：
  1. 并发 Popup 归属竞态：`r3b0_window_open_popups_and_observation` 实跑暴露并发点击第二个 `new_tab` 为 None；根因是 `adopt_new_tabs` 返回“最后插入”而非按 opener 归属；`ec61cb2c` 改为按 clicked tab 的 opener 归属，并新增确定性单测 `concurrent_clicks_return_each_openers_popup`（Red → Green）。
  2. CLI `enable-legacy --project` 无法解析以 `-` 开头的 project key（旧版 project key 形态），且缺少 `profiles update`/legacy `--name`；`21d82a97` 修复并新增 clap 解析单测。

## 未验证与剩余风险

见 [final-gates.md](final-gates.md) 与 [issue-resolution.md](issue-resolution.md) 的剩余项：Windows/Linux 真机、Safari 真机能力、独立 Brave/Edge 产品、真实外部网站登录/MFA、Host SIGKILL 守卫在非 Unix 的实现差异（Windows 复用既有 JobObject）、TUI 无独立环境选择页（通过工具/环境 id 与 CLI/Desktop 管理）。
