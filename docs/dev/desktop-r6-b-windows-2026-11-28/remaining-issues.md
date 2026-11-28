# R6-B Windows 剩余问题

日期：2026-11-28  
状态：执行中，最终按证据更新

## 阻断正式发布（R6-C / 本轮外）

| 编号 | 问题 | 影响 | 关闭条件 |
| --- | --- | --- | --- |
| R6B-W1 | 安装器与 Desktop 未经 Authenticode 签名 | SmartScreen 告警；企业环境可能拒绝 | 真实证书签名 + 时间戳；签名验证脚本 |
| R6B-W2 | 自动更新/回滚未实现 | 安装后无法可信升级 | R6-C 更新链路 + 版本降级保护 |
| R6B-W3 | ARM64 未构建/未验证 | ARM64 Windows 不受支持 | 明确支持范围或构建验证 |
| R6B-W4 | 仓库未定义 Windows 最低版本 | 用户与 QA 无正式基线 | 发布文档明确最低 Windows 版本 |

## 环境限制

| 编号 | 问题 | 说明 | 关闭条件 |
| --- | --- | --- | --- |
| R6B-E1 | 无纯标准用户令牌 | 本机仅有 deny-only Administrators 的 Medium 用户；标准用户安装以非提升方式验证，ACL 跨用户读取只做结构验证 | 创建隔离标准用户并重复安装/ACL 测试 |
| R6B-E2 | 未运行真实 GitHub Actions | 本轮不 push；CI 改动只做静态/YAML 验证 | 推送后观察 Windows matrix + installer job |

## 待验证/产品边界

| 编号 | 问题 | 说明 |
| --- | --- | --- |
| R6B-P1 | 内置终端 Windows 不支持 | README 已声明；不计入 W01–W25 |
| R6B-P2 | 长路径显示 | `display_path` 去掉 `\\?\` 后，>260 字符路径对非 long-path-aware 客户端可能不可用；需长路径专项 |
| R6B-P3 | 显式 DACL | `private_fs` 在 Windows 为 no-op，依赖用户 Profile ACL；若 Profile ACL 被修改，无二次加固 |
| R6B-P4 | 跨用户 ACL 读取 | 无第二标准用户，无法以真实令牌证明拒绝 |
| R6B-P5 | 部分合成测试脚本 | `r6a-duplicates` 使用 shebang 包装器，Windows 无法直接运行；真实 GUI 重复输出由 dogfood/单元测试覆盖 |
| R6B-P6 | 崩溃转储/日志敏感性 | Electron/Runtime crash dump 位置与内容未逐一审阅 |
| R6B-P7 | 性能数据 | 冷/热启动、内存、空闲 CPU 需实测记录；未与 macOS 做无条件比较 |

## 已修复

| 编号 | 问题 | 修复 |
| --- | --- | --- |
| R6B-F1 | Windows 测试脚本把 `undefined` 环境值写成字符串 | 移除 `ELECTRON_RUN_AS_NODE/LEVELER_* : undefined`，否则 Electron 以 Node 模式退出 |
| R6B-F2 | `fileURLToPath('..')` 拖尾反斜杠破坏 Electron 参数 | `path.resolve` 规范化 root |
| R6B-F3 | Windows symlink 需要特权，测试夹具失败 | 使用 junction（无需特权）+ 平台分支 |
| R6B-F4 | Bridge 测试用 shell 包装器，Windows 无法 spawn | 直接以 `process.execPath + fixture` 启动，Bridge 增加测试 argv 注入 |
| R6B-F5 | Snapshot repository 返回 `\\?\` verbatim | 客户端投影用 `display_path`，内部仍保留 canonical |
| R6B-F6 | 保留设备名/ADS/尾随点空格可绕过凭据 denylist | `Workspace` 在 Windows 拒绝这些别名（Full 除外） |
| R6B-F7 | Artifact 测试仅在 Unix 运行 | 解除 Unix 限定，Windows 用 PowerShell 产生真实大输出 |
| R6B-F8 | 媒体 store 无 Windows reparse 测试 | 新增 junction 测试 |
| R6B-F9 | 安装包缺 `VCRUNTIME140.dll` | app-local 随 Runtime 分发 |
