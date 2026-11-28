# R6-B Windows Scheduler 回归

日期：2026-11-28  
状态：进行中

## 1. 现状

- `leveler-schedule` 提供 Windows Task Scheduler 后端；任务以当前用户注册（`LogonType=Interactive`、`RunLevel=Limited`），不保存密码、不使用 SYSTEM。
- 历史修复：LogonTrigger 必须带当前用户 `UserId`，否则任务不会登录触发。
- CI 已有 opt-in acceptance；公开 CI 的 runner 若不支持交互会话，会报告 NOT_VERIFIED 而不是 PASS。

## 2. 本轮验证

命令：

```
LEVELER_TASK_SCHEDULER_ACCEPTANCE=1 \
LEVELER_TASK_SCHEDULER_EVIDENCE_DIR=C:\qlab\r6b-20261128\evidence\scheduler \
cargo test -p leveler-schedule --test task_scheduler_acceptance -- --nocapture --test-threads=1
```

覆盖：

- 当前用户注册与查询；
- 定义/动作/触发器的真实 XML 与 `Get-ScheduledTask` principal；
- 按需启动并验证任务自身写入的 marker（不是退出码）；
- 重复注册去重；
- 删除后不再存在；
- 中文/空格路径（如适用）。

## 3. 结果

待记录。
