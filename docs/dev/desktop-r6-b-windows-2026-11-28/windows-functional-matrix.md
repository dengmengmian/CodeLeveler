# R6-B Windows 功能矩阵（W01–W25）

日期：2026-11-28  
基线：`main` @ `79a57da6` + 本轮 Windows 修复（本地提交 `237229ee`）  
结果：真实 Windows 11 真机、真实安装产物；测试 Provider 用于确定性 GUI 场景，真实 Provider 用于安装版 Dogfood/Goal 与 MCP/Skills/Memory/Review 专项（后者为 source Desktop + 本轮 Windows 修复 runtime 构建，非最终安装副本）。

| 编号 | 功能 | 验证方式 | 结果 |
| --- | --- | --- | --- |
| W01 | 安装 | 未提权 per-user NSIS 静默安装、快捷方式、版本身份、卸载 | **PASS**（`evidence/install/windows-install-evidence.json`） |
| W02 | 首次启动 | 安装版 + 隔离 HOME；无开发工具依赖 | **PASS**（安装验收 + `evidence/dogfood`） |
| W03 | Provider | 安装版读取真实 taotoken Provider/模型并完成真实请求 | **PASS（读取真实配置）**；GUI 新增 Provider 的 onboarding 脚本要求 bigmodel 配置，未执行 → 该子项 NOT VERIFIED |
| W04 | Model Picker | 真实模型显示、选择不创建会话 | **PARTIAL**：安装版模型选择器显示 `deepseek-v4.1-flash-1017`；专门脚本在真实 Provider 等待步骤超时，完整生命周期未跑完 |
| W05 | 普通 Chat | 真实流式回答（安装版） | **PASS**（`evidence/dogfood`） |
| W06 | Thinking | 真实 reasoning 过程截图、不重复 | **PASS**（`evidence/dogfood/thinking.png`；最终单一回答） |
| W07 | Tool Calls | 真实工具执行、输出、退出码 | **PASS**（Dogfood 文件修改/测试；`evidence/desktop-interactions`） |
| W08 | Chat Steer | 运行中追加指令被消费 | **PASS**（Dogfood `steered_while_running=true`；`modes`） |
| W09 | Plan | 真实计划/进度/详情 | **PASS**（`modes`，真实 Runtime/tool；测试 Provider） |
| W10 | Goal | 多步执行、完成、恢复 | **PASS**：`modes` 多窗口 Goal；安装版真实 Provider Goal 创建 `goal-proof.txt` 并 `update_goal` 完成 |
| W11 | Goal Budget | Usage、软提醒、硬限制 | **PASS**（`evidence/desktop-budget`：软提醒 400/20,000；硬限制阻止新回合且 Provider 请求数为 0 增长） |
| W12 | MCP stdio | 真实 Server 启动与调用 | **PASS**（`mcp-desktop` fixture；真实 Provider MCP Dogfood 添加/调用/重启） |
| W13 | MCP HTTP | 真实 Streamable HTTP 连接、工具发现、调用 | **PASS**（`evidence/desktop-mcp`） |
| W14 | Skills | 发现、信任、拒绝、加载 | **PASS**（`evidence/desktop-skills`；`dogfood-skills` 真实 Provider） |
| W15 | Memory | 四命令、存储、Dream/Flush/Forget | **PASS**（`evidence/desktop-memory`；`dogfood-memory` 真实 Provider） |
| W16 | Review | 手动代码/业务 Review、取消、恢复 | **PASS**（`evidence/desktop-review`；`dogfood-review` 真实 Provider 4 条 Finding） |
| W17 | 搜索 | 设置保存与真实搜索工具调用 | **PASS**（`evidence/desktop-search`） |
| W18 | Slash Commands | 内置命令、别名、Thinking、/goal | **PASS**（`evidence/desktop-slash`） |
| W19 | 文件修改 | 新建、修改、删除、重命名 | **PASS**（`files-agent`：write/create/rename/delete；Dogfood 真实修改） |
| W20 | Diff | 增删行与代码展示 | **PASS**（`files-agent` Diff + `dogfood/diff.png`：+5/−1） |
| W21 | 图片 | 选择器粘贴、多图、工具图片、历史、缺失降级 | **PASS（选择器/历史）**；**剪贴板图片粘贴 NOT VERIFIED**（Electron 44 在此主机 `clipboard.write/read` 不暴露图片类型）；拖放为 renderer `DragEvent`，OS 级 Explorer 拖放未验证 |
| W22 | Artifact | 完整大输出、安全分页 | **PASS**（Rust `tool_output_query` Windows；GUI `r2c-tool-output` 30,002 行/165 KB） |
| W23 | 历史 | Session、工具、图片、任务恢复 | **PASS**（Dogfood 重启、`files-and-tabs` 重启、图片历史诊断） |
| W24 | 重启 | 配置与历史恢复、Runtime identity；Runtime/bridge 强杀恢复 | **PASS**（Dogfood 同一 runtime_id/pid；`recovery.mjs` daemon/bridge SIGKILL 后自动恢复） |
| W25 | 卸载 | 程序移除、用户数据保留 | **PASS**（安装验收：快捷方式/程序移除，HOME/profile 保留） |

## 关键证据

- 最终产物身份：`artifacts-manifest.json`（installer `86c0466d…0318`，app `892548b4…7f85`，Runtime `538d024a…045c`）
- 安装版真实 Provider Dogfood：`evidence/dogfood/dogfood-evidence.json`（5 个测试通过、Steer、Diff、重启）
- 真实 Goal：`evidence/desktop-goal/goal-evidence.json`
- 崩溃恢复：`evidence/recovery/recovery-evidence.json`
- 真实 MCP/Skills/Memory/Review：`evidence/dogfood-{mcp,skills,memory,review}/`
- Windows 安全：`evidence/security/`（Permission V2 4/4、Junction、Secret Broker、受限 Shell canary）
- 调度器：`evidence/scheduler/task-scheduler-*.json`
- 桌面单测：`evidence/logs/desktop-unit-win-final.log`（294 tests，292 pass，2 macOS-only skip）

## 未验证项

- 纯标准用户令牌（本机无第二标准用户；以非提升 Medium + deny-only Administrators 验证）。
- GUI 新增 Provider 的 onboarding（脚本绑定 bigmodel 配置）。
- 剪贴板图片粘贴（见 W21）。
- GitHub Actions 远端运行（本轮不 push）。
- ARM64、Windows 正式签名、自动更新（R6-C / 范围外）。
