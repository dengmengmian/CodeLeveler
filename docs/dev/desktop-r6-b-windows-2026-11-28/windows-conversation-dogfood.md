# R6-B Windows 真实对话体验专项

日期：2026-11-28  
结果：**PASS**（安装版 + 真实 Provider，单次多文件任务）

## 1. 实测

- 安装版 `CodeLeveler.exe`，真实 `taotoken / deepseek-v4.1-flash-1017`，隔离 HOME。
- 工作区初始测试失败（`add` 返回差），Agent 阅读、修改、运行测试、新增测试；运行中追加 Steer（subtract 负数用例）。
- 最终 5 个测试全部通过；`src/calculator.py` 包含 `multiply`，最终回答含 `DOGFOOD_R6B_DONE`。
- 关闭 Desktop 后重启，恢复同一 Session 与同一 Runtime；历史计数一致。

## 2. 结构化事实

| 项 | 值 |
| --- | --- |
| UI connected | 677 ms（首次）/ 819 ms（重启） |
| First assistant text | 4,674 ms |
| First tool | 10,667 ms |
| Settle | 34.5 s（含 Steer） |
| User messages | 2 |
| Assistant messages | 6 |
| Receipts | 1 |
| Tool rows | 2，`data-tool-id` 唯一 |
| Running rows / stop 残留 | 0 / false |
| 重启恢复 | 2 user / 6 assistant / 1 receipt / 0 running |
| Diff | `src/calculator.py` +5/−1 |
| Page errors | 0 |

## 3. 截图（本地证据）

`evidence/dogfood/`：

- `thinking.png`（真实 reasoning）
- `tool-running.png`
- `streaming.png`
- `steer-sent.png`
- `final.png`
- `diff.png`
- `restarted-history.png`

未发现重复 Final、重复工具卡、残留 Loading；Steer 在运行中送达并进入下一轮模型上下文。预算提醒的重复问题由独立 `budget-desktop` 覆盖。

## 4. 已知限制

- 该任务的 Windows 文件操作是“新建 + 修改”路径；删除/重命名由 `files-agent` 覆盖。
- 图片多模态与剪贴板限制见 W21。
