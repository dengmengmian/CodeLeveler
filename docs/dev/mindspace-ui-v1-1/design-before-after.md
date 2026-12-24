# 设计对照（Before / After）

沿用已确认的 MindSpace UI V1.1 设计方向：最左图标栏、Rail 第二个 MindSpace 图标与第三个 Graph 入口保持；正文优先；Graphite 浅/深主题 token；资料内部阅读；AI 审核非阻塞；不新增全局导航/主题/大按钮。

## 六张必要对照 + 响应式

| # | 场景 | 修改前 | 修改后 | 同尺寸/主题 | 数据说明 |
| --- | --- | --- | --- | --- | --- |
| 1 | Inspector 关联去重前/后 | `evidence/before/inspector-before-light-1280.png` | `evidence/real-electron/v11-inspector-after-light-1280.png` | 1280×800 浅色 | 同一 Node「Memory Engine」出现 3 行（语义关系/反向链接/Wikilink）；修改后单卡片含 4 条关系 chip、关系详情、Source |
| 2 | 长 Diff 审核前/后 | `evidence/before/review-long-diff-before-light-1280.png`（及 bottom） | `evidence/real-electron/v11-long-diff-after-light-1280.png`（及 bottom / 1000 截断 / 1600 / 960/深浅色） | 1280×800 浅色 | 修改前批准按钮 `top=7031` 离线；修改后底部操作栏常驻视口。修改前夹具长提案 240 行（diff 255 行），修改后 300 行（diff 300+ 行）；1000 行用于正式截断/全文读取验证 |
| 3 | Frontmatter 原显示/优化后 | `evidence/before/frontmatter-before-light-1280.png` | `evidence/real-electron/v11-frontmatter-after-light-1280.png`（另 expanded/source/invalid/dark/960） | 1280×800 浅色 | 同一 8 个 MKP 字段 + 5 个自定义字段（注释/引号/数组/多行/非 ASCII/未知字段）；修改前 CodeMirror 顶部直接展示 YAML，修改后折叠为属性摘要 |

## 深色与 960px 关键适配

| 场景 | 浅色 960 | 深色 1280 | 深色 960 | 1600 浅/深 |
| --- | --- | --- | --- | --- |
| Inspector | `v11-inspector-after-light-960.png`（窄屏抽屉式 overlay，不挤压正文） | `v11-inspector-after-dark-1280.png` | — | 布局断言 PASS |
| 长 Diff 审核 | `v11-long-diff-after-light-960.png` | `v11-long-diff-after-dark-1280.png` | `v11-long-diff-after-dark-960.png` | `v11-long-diff-after-light-1600.png` + 深色断言 PASS |
| Frontmatter | `v11-frontmatter-after-light-960.png` | `v11-frontmatter-after-dark-1280.png` | — | 布局断言 PASS |

## 视觉/交互结论

- Inspector 关联区不再按数据源重复，卡片关系 chip 与详情层次清晰，未把 Inspector 变成 Graph 页面；「在图谱中定位」保留。
- 审核详情阅读区与操作区分层，按钮不遮挡 Diff，主题与窄窗无溢出，审批主操作与次要操作顺序更符合审核节奏（pending: 拒绝/暂缓在左、批准在右）。
- 编辑区顶部属性摘要为低干扰卡片，正文空间保留；完整源码按钮常驻格式栏；深色下 token 对比一致，960px 下摘要与切换不溢出。
- 未新增全局导航项、未重排图标栏、未改动工作区/主题结构。
