# Directory & Language Policy

## 1. 固定系统目录（新 Vault）

```text
MindSpace/
├── Home.md
├── 00-Inbox/
├── 01-Projects/
├── 02-Areas/
├── 03-Knowledge/
├── 04-Resources/
├── 05-Navigation/
├── 90-Templates/
├── .obsidian/        # 可选外部编辑器配置，不要求创建、不被扫描/修改
└── .mindspace/       # MKP 可携带元数据（space.json）；state.sqlite 不入 Vault
```

- 目录名是稳定的英文系统名称，不受 `lang` 影响。
- `init_layout` 创建系统目录与 `Home.md`（已存在则保留字节）；不创建 `.obsidian/`。
- `init_space` 在 `.mindspace/space.json` 写可携带 Space 元数据；state（`state.sqlite`、
  index、revisions、conflicts、capture）在独立 `state_path`，禁止位于 Vault 或同步目录。
- 分类生成子目录：Project/Area 可使用模型提供的正式专名 subject（如
  `01-Projects/CodeLeveler/`，经过 Naming Gate 的 NFC/非法字符/路径/保留名校验）；其它分类不建子目录，
  不因模型分类创建空目录/复杂分类树。

## 2. 语言解析与作用域

解析顺序（组合根 `leveler_app::language::Language::resolve`，与 CodeLeveler 现有 UI
语言规则一致）：
1. `LEVELER_LANG`（进程环境/`EnvSnapshot`）
2. `~/.leveler/config.toml` 顶层 `lang`
3. 系统 `LC_ALL` / `LC_MESSAGES` / `LANG`（仅 `en*` → En，`zh*` → Zh；未知/C/POSIX 继续）
4. 默认 `zh`

- 未新增 `mindspace.language` 配置；`leveler-mindspace` 不依赖 TUI/Desktop。
- 每个 Dream/Organizer 任务在开始（provider 调用前）捕获一次不可变 `Language` 快照，传入
  payload 与宿主 normalize；任务中配置热重载只影响后续任务（集成测试用延迟 Dream 响应
  期间 reload `en→zh`，结果仍按 en 生成且 activity plan summary language=en）。
- `Application::knowledge_output_language()` / `knowledge_route_detail()` 暴露当前解析结果
  供诊断/测试。

## 3. 只控制两类知识输出

`lang=zh`：新建节点的文件名 stem、标题、正文为中文。
`lang=en`：新建节点的文件名 stem、标题、正文为英文（ASCII/Latin stem 不含 Han；正文允许
有限保留的原文引用/技术术语，代码块/行内代码/URL/链接目标不参与语言判断）。
目录名不受语言影响；UI 提示文字仍用 CodeLeveler 现有国际化机制。

## 4. 保留原文与历史内容

- 已有 Node 不因 `lang` 变化自动重命名/翻译/重建；`update_existing` 只做最小补丁
  （`old_text` 必须唯一匹配、不得整篇替换），保留未知 YAML、人工正文、Source、Relation、
  Revision 与历史。
- 技术标识、命令、代码、路径、品牌/专名、MKP schema 键/枚举/稳定 ID 按原文保留。
- 中英文混合输入：模型可保留原文引用/技术词，但生成的标题/文件名/正文需符合目标语言
  Gate；中英混排测试在 `quality.rs` 与语料 `mixed_language` 中有覆盖。

## 5. 验证矩阵

| 验收点 | 证据 |
| --- | --- |
| zh 生成中文文件名/正文 + 英文目录 | `organizer::tests::create_new_generates_host_paths_language_and_risk_policy`；`mindspace_language` 真实 App+Mock；真实 App zh 验收 `real-provider-app-zh.log` |
| en 生成英文文件名/正文 + 英文目录 | `organizer` 单测；`mindspace_language`；真实 Product en 验收 `real-provider-product-en.log`（config `lang=zh` + `LEVELER_LANG=en` 覆盖，断言 ASCII 文件名+英文目录） |
| 环境变量 > config > system > 默认 zh | `language::tests::env_override_beats_config_and_system`、`config_beats_system_locale_and_defaults_to_zh`（注入环境纯函数，无全局竞态） |
| 任务中配置变化不改快照 | `mindspace_language::...`: 延迟 Dream 响应期间 reload en→zh，en 快照结果成功，activity summary language=en；下一次读取为 zh |
| 已有笔记不被重命名/翻译 | `mindspace_language`：zh 笔记在切 en 后 node_id/path/revision 不变；新任务生成英文笔记；`quality` 语言 Gate 只作用于新建/更新文本 |
| 文件名冲突/重复 node | 路径 NFC+小写 key、磁盘存在、内容指纹；`organizer` 单测冲突/重复拒绝；`quality` 命名单测非法/保留/模糊后缀/NFC |
| 中英文混合技术内容 | `quality` 单测 code/quote 豁免；语料 mixed_language 真实 Provider 覆盖 |
