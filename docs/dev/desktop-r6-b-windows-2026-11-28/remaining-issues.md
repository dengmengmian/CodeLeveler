# R6-B Windows 剩余问题

日期：2026-11-28  
结论：Windows Desktop 适配与真机验收基本完成；正式发布仍被签名/更新链路阻断（R6-C）。以下为精确剩余项。

## 阻断正式发布（R6-C / 本轮外）

| 编号 | 问题 | 影响 | 关闭条件 |
| --- | --- | --- | --- |
| R6B-W1 | 安装器与 Desktop/EXE 未 Authenticode 签名 | SmartScreen 告警；企业可能拒绝 | 真实证书签名 + 时间戳 + 验证脚本 |
| R6B-W2 | 自动更新/回滚未实现 | 安装后不能可信升级 | R6-C 更新链路 + 降级保护 |
| R6B-W3 | ARM64 未构建/未验证 | ARM64 Windows 不支持 | 明确范围或构建验证 |
| R6B-W4 | 仓库未定义 Windows 最低版本 | 用户/QA 无正式基线 | 发布文档明确最低版本 |

## 未验证 / 环境限制

| 编号 | 问题 | 说明 | 关闭条件 |
| --- | --- | --- | --- |
| R6B-E1 | 无纯标准用户令牌 | 当前账号为 Medium + deny-only Administrators；安装以非提升方式验证；无法用第二标准用户实测 ACL 拒绝 | 隔离标准账户重复安装/ACL 测试 |
| R6B-E2 | GitHub Actions 远端未运行 | 本轮不 push；CI 改动仅 YAML/本地等价验证 | 推送后观察 Windows matrix 与 installer job |
| R6B-E3 | 剪贴板图片粘贴 NOT VERIFIED | Electron 44 在本机 `clipboard.write/read` 不暴露图片类型；选择器/多模态/工具图片已验证 | 真实截图/剪贴板来源的 Paste 实测，或改用系统剪贴板读取能力 |
| R6B-E4 | Provider 新增 GUI 未验证 | `provider-onboarding` 绑定 bigmodel 配置，本机为 taotoken；读取真实 Provider 已通过 | 用 taotoken 的可配置夹具或真实 GUI 操作补测 |
| R6B-E5 | Model Picker 完整脚本部分失败 | 真实模型显示/选择器打开成功；脚本在真实 Provider 等待阶段超时 | 复跑并定位等待条件（勿把超时当产品失败） |
| R6B-E6 | r6a-duplicates 未在 Windows 运行 | synthetic peer 使用 shebang 包装器；真实重复输出由 Dogfood/单测覆盖 | 原生 Windows peer 夹具 |
| R6B-E7 | Desktop 主进程强制终止未注入 | Runtime daemon 与 bridge 的 SIGKILL 恢复已通过；正常关闭/重启已覆盖，但 Electron 主进程崩溃后的 Host 处置未单独实测 | 强杀 Desktop 并证明 Host/会话恢复或安全退出 |
| R6B-E8 | Windows IME 组合输入未验证 | 现有 `ime-real-harness.mjs` 依赖 macOS 输入法；本轮未在 Windows 上驱动真实 IME（候选窗、组合中 Enter、Esc） | Windows IME 真机 harness |
| R6B-E9 | OS 级文件拖放未验证 | `image-input.mjs` 的拖放是 renderer 内 `DragEvent`；未从 Windows Explorer 发起真实 OLE 拖放 | Explorer 真拖放或等价 OS 级自动化 |

## 产品边界 / 已知缺口

| 编号 | 问题 | 说明 |
| --- | --- | --- |
| R6B-P1 | 内置终端 Windows 不支持 | README 已声明；不纳入 W01–W25 |
| R6B-P2 | 长路径显示 | `display_path` 去掉 `\\?\` 可能让 >260 字符路径对非 long-path-aware 客户端不可用；未专项验证 |
| R6B-P3 | 显式 DACL | `private_fs`/媒体权限在 Windows no-op，依赖 Profile ACL；外部修改 ACL 时无二次加固 |
| R6B-P4 | 缺失命名路径 fence | 受限 Shell 仍可创建原本缺失的 AGENTS.md/.leveler（SEC-02/04/05B/06B），已创建对象仍受保护 |
| R6B-P5 | 预算新纪元显示 | 硬限制阻止的新回合会开启新 epoch（0 spend），transcript 显示“预算用尽”，dock 可能回到 normal；上一 epoch 的 exhausted 状态可通过查询观察到 |
| R6B-P6 | 崩溃转储/日志敏感性 | Electron/Runtime crash dump 位置与内容未逐一审阅 |
| R6B-P7 | 性能数据 | 仅单次本机采样；未做长会话/多显示器/高 DPI 的定量基线 |

## 本轮已修复（Windows）

- Desktop 启动：移除把 `undefined` 写成字符串的环境变量；规范化 `fileURLToPath` 的尾反斜杠；安装版启动路径。
- 测试夹具：junction（无需特权）、Bridge peer 直接以 Node 启动、Windows PowerShell/cmd 命令。
- 安装：NSIS per-user 安装器、Runtime/confine/vcruntime 打包、候选版本身份、快捷方式、卸载与数据保留。
- 路径：Win32 设备名/ADS/尾随点空格/`//?/` 别名拒绝；客户端 workspace 路径去 verbatim；文件树 `/` 分隔。
- 稳定性：只读查询丢失不回写全局 uncertain 冻结；命令菜单在终端刷新完成前不被误判为永久禁用（测试侧等待）。
- 媒体：junction 拒绝与 sweep 不跟随；工具图片/历史/缺失降级验证。
