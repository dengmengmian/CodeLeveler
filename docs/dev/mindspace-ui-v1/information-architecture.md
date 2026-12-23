# 信息架构与导航状态模型

## 窗口级模型

```text
CodeLeveler 主进程
├── Chat Window（聊天/任务，独立 renderer 状态）
├── MindSpace Window（独立原生窗口，独立 renderer 状态）
└── 共享 Runtime Bridge → Runtime Host → MindSpace Knowledge Authority
```

两个窗口不共享内存 UI 对象，只共享：
1. 主进程中的唯一 Bridge 和事件广播；
2. 当前会话 ID（聊天窗口发布，主进程持久化，MindSpace 读取/监听变化）；
3. 主题设置（localStorage storage 事件）；
4. Runtime 权威知识与审批/修订/权限语义。

## MindSpace 导航状态

| 状态 | Tab key | 入口 | 内容 |
| --- | --- | --- | --- |
| 首页 | `home` | Rail 知识首页 / 初始默认 | 状态统计、最近笔记、空 Vault / 无会话 / 非 MindSpace 后端引导 |
| 笔记 | `note:<node_id>` | 文件树、Wikilink、图谱节点、最近、审核目标 | 阅读/编辑 Markdown，Inspector 关联/来源/历史 |
| 资料 | `asset:<asset_id>` | 文件树资源、笔记 Source 深链、审核证据、图谱来源节点 | PDF/图片/DOCX/TXT + OCR/Vision + 来源信息 |
| 图谱 | `graph` | Rail 固定图谱图标、首页统计、Inspector“在图谱中定位” | 全局/局部图谱 |
| 审核 | `reviews` | Rail 审核入口、Inspector 待处理提示 | 提案/待处理事项及 Diff/证据 |
| 维护 | `maintenance`（子 tab usage/maintenance/settings） | Rail 设置维护、首页引导 | 嵌入 R5.1 投影 |

不增加重复的正文操作按钮；不把 Proposal/Source/Revision 数据库实体作为文件树主要导航。`05-Navigation` 是普通知识目录，不作为图谱的替代入口。

## 历史与标签

- Tab 状态：`{key,type,id,title}`，最多 48 个（`MAX_TABS`），最近激活保持在 `activeKey`。
- 历史栈保存可回退的 Tab key，最多截取最近 48 条；Alt+Left/Right（macOS `⌥←/→`）前进/后退；从 Rail 打开图谱/审核也 push 历史（修复了无返回路径）。
- 任何打开笔记/ Wikilink/ 来源跳转产生 Tab 或激活现有 Tab，不重复创建同名 Tab。
- 关闭 Tab 前若笔记 dirty，弹确认；取消保留 Tab 与草稿。

## 持久化真相

| 键 | 内容 | 清洗 |
| --- | --- | --- |
| `codeleveler.mindspace.workspace.v1.<session_id>` | spaceId、tabs、activeKey、history/historyIndex、expanded、explorerOpen、inspectorOpen、inspectorTab、graphScope、graphRelationType、drafts | `sanitizePersisted`：类型/键一致性、字符串长度、控制字符、重复项、仅允许 dirty note 对应已有 note Tab、草稿总大小上限；损坏 JSON 回退默认 home |
| `codeleveler.settings.v1` | 现有共享主题等设置 | 只同步 theme，不改变其他设置 |
| `mindspace-session.json`（主进程 userData） | 最近确认的 session_id | 128 字符内且 `^[A-Za-z0-9._:-]+$`；无效则忽略 |
| `mindspace-window.json`（主进程 userData） | MindSpace window bounds | 数字校验、最小 960×600、主屏可见区域检测 |

保存草稿仅在保存/冲突变更或 220ms debounce 后写入；会话切换前按旧 `state.sessionFor` 落盘（`persistFor`），避免串写新 session key。

## 非 MindSpace 后端状态

首页与维护视图根据 `query_mind_space` 的 `backend/initialized/reason` 显示：空 Vault 引导、无会话引导、Legacy Memory、Disabled、未初始化卡片，并提供维护/用量/Chat 设置入口；审核/图谱视图明确说明当前后端不提供对应投影，不伪造数据。
