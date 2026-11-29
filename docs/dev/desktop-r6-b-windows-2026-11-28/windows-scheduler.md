# R6-B Windows Scheduler 回归

日期：2026-11-28  
结果：**PASS**（真实 Task Scheduler，当前用户、非提升）

## 执行

```
LEVELER_TASK_SCHEDULER_ACCEPTANCE=1 \
LEVELER_TASK_SCHEDULER_EVIDENCE_DIR=C:\qlab\r6b-20261128\evidence\scheduler \
cargo test -p leveler-schedule --test task_scheduler_acceptance -- --nocapture --test-threads=1
```

## 事实

- 任务注册、查询、删除均在当前用户 `code` 下完成；未使用 SYSTEM、未保存密码、未提权。
- `trigger`、`execution`、`dedup` 均为 `VERIFIED`；任务自身写出的 marker 被读取，而不是相信退出码。
- 任务标签唯一（`com.leveler.schedule.a663968ba86d0d8d`），证据：`evidence/scheduler/task-scheduler-*.json`。
- LogonTrigger 的当前用户语义沿用既有回归修复；本轮未出现缺少 UserId 的回归。

结论：Windows 唤醒后端在本次 RC 上无回归。
