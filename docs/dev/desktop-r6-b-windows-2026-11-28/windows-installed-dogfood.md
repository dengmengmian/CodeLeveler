# R6-B Windows 安装版 Dogfood

日期：2026-11-28  
状态：进行中

## 1. 产物

- 安装器：待记录（路径与 SHA-256）
- 安装目录：`C:\qlab\r6b-20261128\install\CodeLeveler`（隔离，不覆盖正式安装）
- Runtime：`resources/runtime/leveler.exe`（SHA-256/--version 待记录）
- Desktop：`CodeLeveler.exe`（ProductVersion 待记录）

## 2. 真实业务任务

工作区：`C:\qlab\r6b-20261128\workspaces\dogfood-r6b`

初始状态（真实失败）：

```
python -m unittest discover -s tests -t .
# FAIL: test_add: -1 != 5
```

任务要求 Agent：

1. 阅读 README、`src/calculator.py`、`tests/test_calculator.py`；
2. 修正 `add`；
3. 新增 `multiply` 并补测试（含负数）；
4. 运行测试直到全部通过；
5. 运行中由用户追加一条 Steer（为 `subtract` 增加负数用例）；
6. 最终只输出 `DOGFOOD_R6B_DONE`。

验收：

- 真实 Provider（taotoken / deepseek-v4.1-flash-1017）完成流式回答与工具调用；
- 真实文件被修改，测试由失败变通过；
- Steer 被本次运行消费；
- Diff 面板可读；
- 关闭 Desktop、重启后 Session 与历史恢复；
- 不出现重复 Final、重复工具卡、残留 Loading。

## 3. 证据

由 `apps/leveler-desktop/scripts/installed-dogfood.mjs` 生成：

- `dogfood-evidence.json`
- `thinking.png` / `tool-running.png` / `streaming.png` / `steer-sent.png` / `final.png` / `diff.png` / `restarted-history.png`
- `approval-card.png`

## 4. 结果

待执行。
