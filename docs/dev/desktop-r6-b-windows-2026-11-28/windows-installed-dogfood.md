# R6-B Windows 安装版 Dogfood

日期：2026-11-28  
结果：**PASS**（本地未签名 RC；正式签名/更新仍属 R6-C）

## 1. 产物与身份

- 安装器：`target/desktop-rc-windows/installer/CodeLeveler-1.0.30-r6b.1-Windows-x64-Setup.exe`，SHA-256 `86c0466dc09444f38f798669ba6c503a365eb42d226db595c09d877b341b0318`，131,592,016 bytes。
- 安装目录：`C:\qlab\r6b-20261128\install\CodeLeveler`（隔离，不覆盖正式安装）。
- 安装后 `CodeLeveler.exe` FileVersion `1.0.30.6` / ProductVersion `1.0.30-r6b.1`，SHA-256 `892548b448e6a968ca104c41aefc9356374e74f146743a7804989b7b79057f85`；Runtime `--version` 为 `1.0.29 (86dbc6ee368d)`，SHA-256 `538d024a89625c8c7e9a03a924d90509c5bdb073ce3c25ed7cb54efd533d045c`，`runtime_info.build.dirty=false`。
- Runtime `resources/runtime/leveler.exe`、`leveler-confine.exe`、`vcruntime140.dll` 均在；confine 退出码 23 透传。
- 安装器与 app 均 **NotSigned**（无 Authenticode 证书）。

## 2. 真实任务

工作区：`C:\qlab\r6b-20261128\workspaces\dogfood-r6b`（真实 git 仓库，初始测试失败）。

Agent 完成：

1. 阅读 README/src/tests；
2. 修正 `add`；
3. 新增 `multiply` 与测试；
4. 运行 `python -m unittest discover -s tests -t .`；
5. 运行中接收 Steer（subtract 负数用例）；
6. 最终 `DOGFOOD_R6B_DONE`。

结果：**5 tests OK**，`src/calculator.py` 含 `multiply`；Diff `+5/−1`；关闭/重启后恢复 2 条用户消息、7 条 assistant、1 个 receipt、同一 Runtime（pid/runtime_id 不变），无 Loading 残留。

截图与 JSON：`evidence/dogfood/`。

## 3. 真实 Goal（安装版）

`installed-goal.mjs`：真实 Goal 在 20.5 s 内创建 `goal-proof.txt`（`GOAL_REAL_OK`），`update_goal` 完成并回到 Chat。证据：`evidence/desktop-goal/goal-evidence.json`。

## 4. 崩溃恢复（同一干净 Runtime）

`recovery.mjs`（source-mode Electron + 最终干净 release Runtime + 测试 Provider）：SIGKILL Runtime daemon 后自动拉起新 pid 并保持同一 Session；SIGKILL Desktop bridge 后连接横幅出现并自动恢复；Provider 401、缺失/恢复工作区、删除/恢复预览文件均按真实状态处理。证据：`evidence/recovery/recovery-evidence.json`。Desktop 主进程强制终止未单独注入。

## 5. 真实 MCP / Skills / Memory / Review

这些专项为 source-mode Desktop + 本轮 Windows 修复 runtime 构建（非最终安装副本），真实 Provider：

- MCP：`evidence/dogfood-mcp`（真实 Server 添加、Agent 调用 echo/add/env_probe、完整输出、失败、Plan 拒绝、重启）
- Skills：`evidence/dogfood-skills`（真实 Provider 使用/拒绝/内容变更/Full/重启）
- Memory：`evidence/dogfood-memory`（真实 remember/memory/dream/flush/forget，config 前后哈希一致）
- Review：`evidence/dogfood-review`（真实 Provider 4 条 Finding、代码/业务/交付审查、重启恢复）

## 6. 数据安全

- 安装/卸载验收使用隔离 HOME/profile；卸载后两层用户数据保留。
- 真实 Provider 配置来自隔离副本，未打印密钥；真实 HOME 的 Memory 测试只写入并删除唯一标记文件，配置哈希前后一致。

## 7. 限制

- 安装器未签名；Windows SmartScreen 会告警，正式分发需 R6-C 签名。
- 纯标准用户令牌不可用（本机无第二标准用户）；安装以非提升 Medium + deny-only Administrators 验证。
- 剪贴板图片粘贴未验证（见 W21）。
