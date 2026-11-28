# R6-B Windows 真实对话体验专项

日期：2026-11-28  
状态：进行中（真机安装版执行后补结果）

## 1. 要求

继承 R6-A-D：不只是“Agent 最后成功”，而是观察 Windows Desktop 整个输出过程：

1. 用户消息只出现一次；
2. Assistant Final 只标记真正最终答案；
3. Tool Card 不重复；
4. 终态错误不重复；
5. Thinking 不闪烁（live → settled 不重建/闪回）；
6. Goal/Plan 不重复；
7. 没有旧 todo-dock；
8. 预算提醒不重复；
9. Scroll 不被强制拉到底；
10. 审批卡可操作；
11. 结束后无 Loading 残留；
12. 历史重播与实时一致。

## 2. 执行方式

安装版 `installed-dogfood.mjs` 使用真实 Provider、真实 Runtime、真实工作区：

- 多文件 Python 任务（含一次真实测试失败与修复）；
- 运行中追加 Steer；
- 关闭 Desktop 后重启，恢复同一 Session；
- 截取 Thinking / Tool Running / Streaming / Steer / Final / Diff / Restarted history；
- 结构化断言：最终答案唯一、tool id 唯一、settle 后无 running row / stop 控件、重启后历史计数一致、Runtime identity 不变。

## 3. 结果

待执行。证据目录：`evidence/dogfood/`。
