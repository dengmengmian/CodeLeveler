# 通用 Runtime / MuxLayer 复用复核（R4架构）

## 1. 可复用的通用机制（Browser Capability）

- `leveler-browser` crate（仅依赖 `leveler-core`）：Discovery/Identity/Trust、协议协商（CDP/WebDriver）、Snapshot/Ref/Generation、Session/Tab 所有权、per-scope ephemeral instance、环境/Profile 模型与 OS 锁、Launcher/进程清理（Unix orphan guard / Windows JobObject 依赖）、取消与副作用语义、VerificationStore、CLI/Server 共享投影接口。
- `leveler-tools` 的 3 个薄工具：仅做 schema/解析/取消桥接/结构化输出；不绑定 CodeLeveler 产品配置或领域语义（但工具描述提及 Browser 选择器/环境契约）。
- 公共 API 足够独立宿主直接嵌入：`Browser::new_with_host_config`, `navigate_selection_in`, `snapshot`, `act`, `inspect`, `new_tab_in/close_tab_in/select_tab_in`, `open_environment/close_environment`, `shutdown`, `BrowserHostConfig/BrowserEnvironment`。

## 2. 独立最小宿主实验（实际运行，非假设）

- 临时独立 crate `r4-muxlayer-probe`（临时目录中的独立 crate，不属于产品仓库）依赖仅 `leveler-browser` + `leveler-core` + tokio/serde_json；**没有** `leveler-app`、`leveler-cli`、`leveler-server`、`leveler-tools`、Coding/Workspace/Provider。
- 程序：本地起 TCP HTTP 页面 → `BrowserHostConfig::empty` + Headless ephemeral → `Browser::new_with_host_config` → `navigate_selection_in` → `snapshot` → `shutdown`；无 CodeLeveler 安装/CLI/数据库/`~/.leveler`。
- 运行结果（最终源码 leveler-browser）：`R4_MUXLAYER_REUSE` JSON：boundary=`leveler-browser + leveler-core only`；独立 crate=true；browser=`Google Chrome for Testing (chrome-for-testing:6b400d65, cdp) Chrome/159.0.8154.112`；environment_kind=ephemeral；navigate_ok=true；snapshot_ok=true；snapshot_title=`R4 MuxLayer Probe`；摘录 `heading "MINIMAL HOST PAGE"`。编译 12.94s（共享 target cache）；进程关闭后无残留（程序删除临时 root/浏览器 shutdown）。证据：`evidence/runtime-reuse/muxlayer-minimal-host.json`。

## 3. 需宿主适配的部分

| 层 | MuxLayer 需要实现/适配 | 说明 |
| --- | --- | --- |
| Host 配置/Profile 管理 | `BrowserHostConfig`：ephemeral root、legacy dir、session_state_dir、`environments`（binding、profile dir、lock、mode、kind、visibility） | 由宿主 UI/设置/文件持久化；Browser 不读写产品配置文件 |
| 环境/Profile 生命周期入口 | 对应 Host 命令/UI 调用 create/update/remove/delete-data/open/close/legacy；周期/版本 observer | 可复用 Browser API，需宿主命令/HTTP/IPC/UI 适配 |
| 工具/权限投影 | 定义并暴露 `browser_tab/act/inspect`（或等价结构化工具）；将 ToolContext 的 session/agent identity 映射 BrowserSessionId；权限/NetworkScope/取消与结果语义按宿主策略 | 工具封装在 `leveler-tools` 按通用 Tool trait 编写；需宿主工具注册/能力开关/结果信任标记 |
| Host Runtime 绑定 | 在会话结束/子 Agent 结束/任务取消/进程退出时调用 `close_session`/shutdown；Unix orphan guard / Windows JobObject 依赖由进程启动环境保证 | 产品 Host 现有桥接不能直接假定存在；MuxLayer 需生命周期钩子 |
| 平台/身份策略 | 复用 discover/identity/trust 数据模型；OS 签名/Trust 预设按宿主设置（例如可配置白名单/审批） | 通用层不包含产品默认设置/品牌名 |
| Server/Desktop/CLI/TUI | 非 Runtime 必需；MuxLayer 只需实现自己的控制面；共享 HTTP/SSE/桌面壳需另做适配 | R4 未修改 MuxLayer 仓库 |

## 4. 耦合/缺口与最小后续工作

- **无产品代码依赖耦合**；潜在耦合在环境 id 校验、profile 目录/锁、流式 snapshot trust marker 文案、工具 schema 描述等公共边界，需 MuxLayer 按其产品语气/权限模型包装，而非复制 Runtime。
- 最小后续工作（MuxLayer 独立仓库）：加 `leveler-browser`+`leveler-core` 依赖；实现 `BrowserHostConfig` 提供器与 Profile 配置存储；提供 3 个工具薄封装 + capability/permission/cancellation 映射；生命周期钩子（session/child/close/shutdown）；用本实验的 navigate/snapshot/act 测试路径扩展至真实任务；不需要引入 CodeLeveler CLI/Server/Desktop 或复制 Agent Loop。
- 本次未修改 vendored CUA Driver / MuxLayer 仓库；未提交临时 probe crate 源码（仅报告与脱敏日志）；未发现必须复制产品 Runtime 才能复用的阻塞。
