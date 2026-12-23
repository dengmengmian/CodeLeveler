# 跨平台与正式发布缺口

| 项 | 状态 |
| --- | --- |
| macOS arm64 本地开发/验证 | PASS（本轮所有实测环境） |
| Windows Desktop/TUI/CLI/Runtime | NOT_TESTED |
| Linux Desktop/TUI/CLI/Runtime | NOT_TESTED |
| 真实 Electron R5 复跑 | BLOCKED（缺 desktop `node_modules`/Electron 依赖；未安装/未改依赖） |
| 真实 Obsidian GUI 复跑 | NOT_TESTED（缺 playwright 依赖；仅兼容性代码测试） |
| 打包安装（CodeLeveler.app / Homebrew） | NOT_TESTED；未替换 `/opt/homebrew/bin/leveler` |
| Release 构建/性能 | NOT_TESTED；本轮性能为 debug 测试二进制 |
| Provider 账单对账 | NOT_TESTED |
| 真实 Anthropic / 其他 Provider | NOT_TESTED |
| 多日 Dogfood | NOT_TESTED |
| 备份加密/密钥管理 | 未实现（未自研密码学；本地 0600/0700 + OS 权限） |
| FullAccess Shell Vault 写隔离 | 按用户明确决定不实现、不新增 BLOCKER |

**发布结论**：不满足正式发布（Release）条件：`RELEASE_READINESS = NOT_GO`。本地 macOS V1 工程闭环与跨平台/正式发布资格分开判定。
