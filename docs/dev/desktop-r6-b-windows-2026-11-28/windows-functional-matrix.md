# R6-B Windows 功能矩阵（W01–W25）

日期：2026-11-28  
状态：进行中，结果在真机执行后填写。所有“PASS”必须对应真实 Windows GUI 操作或真实安装产物；测试脚本使用隔离 HOME/workspace。

| 编号 | 功能 | 验证方式 | 结果 |
| --- | --- | --- | --- |
| W01 | 安装 | NSIS per-user 静默安装到独立目录；检查文件/版本/快捷方式/卸载 | 待执行 |
| W02 | 首次启动 | 安装版启动、无开发依赖、provider 配置生效 | 待执行 |
| W03 | Provider | GUI 读取真实 Provider/模型；配置指纹不变 | 待执行 |
| W04 | Model Picker | 打开/关闭不创建会话；真实模型可选 | 待执行 |
| W05 | 普通 Chat | 真实流式回答（已安装版 + 真实 Provider） | 待执行 |
| W06 | Thinking | 真实 reasoning 状态可见；最终不重复 | 待执行 |
| W07 | Tool Calls | 真实工具执行、输出、退出码 | 待执行 |
| W08 | Chat Steer | 运行中追加指令被消费 | 待执行 |
| W09 | Plan | 真实计划、进度、详情 | 待执行 |
| W10 | Goal | 多步执行、完成/恢复 | 待执行 |
| W11 | Goal Budget | Usage、软提醒、硬限制 | 待执行 |
| W12 | MCP stdio | 真实 Server 启动并调用 | 待执行 |
| W13 | MCP HTTP | 真实连接、工具发现与调用 | 待执行 |
| W14 | Skills | 发现、信任、拒绝、加载 | 待执行 |
| W15 | Memory | 四命令、存储、Dream/Flush | 待执行 |
| W16 | Review | 手动代码/业务 Review | 待执行 |
| W17 | 搜索 | 设置保存与真实搜索工具 | 待执行 |
| W18 | Slash Commands | 内置命令与 Skills | 待执行 |
| W19 | 文件修改 | 新建、修改、删除、重命名 | 待执行 |
| W20 | Diff | 增删行与代码展示 | 待执行 |
| W21 | 图片 | 粘贴、拖放、预览、工具图片 | 待执行 |
| W22 | Artifact | 完整大输出、安全分页 | 待执行 |
| W23 | 历史 | Session、工具、图片、任务恢复 | 待执行 |
| W24 | 重启 | 配置与历史正确恢复 | 待执行 |
| W25 | 卸载 | 用户数据保留、程序移除 | 待执行 |

## 说明

- 已安装版核心任务（W02/W05/W06/W07/W08/W19/W20/W23/W24）由 `scripts/installed-dogfood.mjs` 在一次真实对话中覆盖。
- W01/W25 由 `scripts/windows-install-acceptance.mjs` 覆盖。
- W12/W13 由 `scripts/mcp-desktop.mjs`（真实 stdio + HTTP fixture）覆盖。
- W14 由 `scripts/skills-desktop.mjs` + `skills-dogfood.mjs` 覆盖。
- W15 由 `scripts/r6-memory.mjs` + `r6-memory-dogfood.mjs` 覆盖。
- W16 由 `scripts/review-desktop.mjs` + `review-dogfood.mjs` / `real_review_windows` 覆盖。
- W17 由 `scripts/search-desktop.mjs` 覆盖。
- W18 由 `scripts/commands-slash.mjs` 覆盖。
- W21 由 `scripts/image-input.mjs` + `tool-images.mjs` 覆盖。
- W22 由 `scripts/r2c-tool-output.mjs` 与 Rust `tool_output_query`（本轮解除 Unix 限定）覆盖。
- W09/W10 由 `scripts/modes.mjs`（真实 Electron + 测试 Provider 的真实工具执行）覆盖；真实 Provider 的 Goal 由 dogfood/预算专项补充。
- W11 由专项预算 GUI 测试覆盖（待补）。
