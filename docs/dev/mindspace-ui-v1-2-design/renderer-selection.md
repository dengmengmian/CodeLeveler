# Markdown / YAML / 高亮方案选择

## 结论

1. **Markdown 解析**：沿用产品已依赖的 `marked` 18.0.14（MIT），用 `marked.lexer` 生成 token，再通过自有 DOM allowlist writer 创建安全节点；不直接使用 `marked.parse` 的 HTML 字符串，不用正则拼接 HTML。
2. **安全渲染**：任何模型 / 用户 Markdown 中原始 HTML 只作为文本节点；所有标签、属性由渲染器创建；协议 / 路径 allowlist；不把渲染后的 HTML 存回 Vault 或作为编辑真源。
3. **代码高亮**：原型使用 highlight.js 11.11.1（BSD-3-Clause，common 构建）本地打包；正式实现可沿用或将语言集合裁剪到 Markdown 笔记常用语言（rust、javascript、typescript、json、bash、yaml、markdown、text 等）并按需懒加载。
4. **Frontmatter 校验**：使用 `yaml` 2.8.2（ISC）只读解析用于合法性判断与 Properties 投影；编辑只做原始字符串行 / 字段跨度替换；不整块重写 YAML。
5. **编辑器**：继续使用 CodeMirror 6 与现有 Editor Adapter；不引入富文本引擎、ProseMirror、TipTap 或第二套 Markdown 解析器。

## 为什么不是别的方案

| 候选 | 评估 | 不选 / 选的原因 |
| --- | --- | --- |
| `marked.parse` 直接输出 HTML | 最快原型路径 | 需要额外 sanitizer 处理模型 / 用户内容，HTML 字符串进入 DOM 的边界不可控；当前产品已采用 lexer + DOM writer，继续沿用更安全且不增加 sanitizer 依赖 |
| markdown-it | 插件生态成熟、源码位置信息好 | 引入第二套解析器；当前产品与测试都基于 marked 18；迁移成本高且无必要。若未来需要精确源位置 / 插件，可单独评估，但不在 V1.2 双轨 |
| commonmark.js + GFM 插件 | CommonMark 严格参考 | API 较旧，GFM 表格 / 任务需额外插件；token 模型不如 marked 直观；不优于现有依赖 |
| remark / unified | AST 生态丰富、位置信息完整 | 依赖树大（micromark/mdast 等），前后端包体与供应链面显著增加；当前不需要 AST 转换写回 |
| 自研 Markdown 解析器 | 无第三方依赖 | 不符合“成熟、经过许可证和安全审计的解析方案”；CommonMark 边界多，禁止 |
| 正则渲染 | v0.2 做法 | 不能正确覆盖嵌套列表、表格、转义、链接、代码围栏；不可接受 |
| 继续用前端 `frontmatter.mjs` 启发式解析 | 不改依赖 | 已被证明拒绝 serde_yaml 零缩进序列；仅继续修补启发式不可靠；用成熟 YAML parser 做校验，保留原始偏移编辑 |
| 引入 YAML 序列化回写 | 编辑方便 | 会改变引号、注释、字段顺序、块标量、换行；违反无损 Frontmatter 契约 |
| highlight.js | 轻量、常见语言、本地可打包、BSD-3 | 原型与生产可复用；若语言很多可懒加载/裁剪。替代 Prism（也 MIT）同样可行，但无需额外比较成本 |
| 直接使用 CM6 内置 Markdown 高亮 / Lezer | 编辑器内无需额外库 | 仅用于编辑区语法着色；阅读模式仍需代码高亮；两者职责分开 |

## 依赖、许可证与供应链

| 依赖 | 许可证 | 当前状态 | 正式实现计划 |
| --- | --- | --- | --- |
| `marked` 18.0.14 | MIT | **已在 `products/codeleveler/desktop/package.json`** | 复用，不新增 |
| CodeMirror 6 相关包 | MIT | **已在产品依赖与 `src/vendor/codemirror6.mjs`** | 复用，不新增编辑器 |
| `highlight.js` 11.11.1 | BSD-3-Clause | 原型本地打包 | 评估后加入 desktop 依赖或仅引入所需语言子集；更新 `THIRD_PARTY_NOTICES.md` 与 lockfile；审查包体、source map、CSP |
| `yaml` 2.8.2 | ISC | 原型本地打包 | 评估后作为 desktop 依赖加入（读取 / 校验 YAML）；仅在渲染进程读取；不引入 Node-only API |

- 原型本地 vendor 文件与许可证在 `docs/design/mindspace-ui-v1-2/prototype/vendor/licenses/`。
- 正式实现不得从 CDN 加载脚本 / 样式 / 字体；不得引入远程代码；依赖升级需独立变更与许可证 / 安全审查。

## CommonMark / GFM 支持范围

**目标支持**：ATX 标题 H1–H6；段落与软 / 硬换行；强调、加粗、删除线；有序 / 无序 / 嵌套 / 多级列表；任务列表（阅读只读复选框）；引用与嵌套引用；分隔线；行内代码；围栏代码块（语言标识）；GFM 表格（对齐、单元格内联标记、长表格滚动）；标准 http(s) 链接；图片（本地受控）；Wikilink（自定义扩展）；文件 / 附件相对链接（Vault 解析）；反斜杠转义、HTML 实体；中英文混排。

**明确不支持 / 不冒充**：原始 HTML 渲染（按文本显示）；数学公式（`$...$` / `$$...$$` 仅文本）；Mermaid；脚注；自定义容器；嵌入 `![[...]]`；自动目录指令；HTML 注释原样渲染；单元级内联 HTML 标签。后续如需要，作为独立扩展评估与安全审查，不在 V1.2 中假称支持。

## 渲染安全设计

1. **解析与输出分离**：`marked.lexer(md, {gfm:true})` → token；渲染器逐 token 创建 DOM（`createElement` / `createTextNode`），不对模型输出使用 `innerHTML`。
2. **HTML**：`html` token 写为纯文本段落 / 文本节点。
3. **链接**：
   - `http:` / `https:` 且无 username/password → `<a href target="_blank" rel="noopener noreferrer">`；
   - 其他带 scheme 协议（`javascript:`、`data:`、`vbscript:`、`file:` 等）→ 不生成可点击链接，显示拒绝样式；
   - `#anchor` → 内部标题滚动；
   - 相对路径 → 仅经 Vault 路径解析回调映射为已有笔记 / Asset；绝对路径 / `..` / 反斜杠 / 控制字符拒绝；
   - 其余 → 缺失 / 损坏链接样式，不给可执行目标。
4. **图片**：只接受解析到本地演示 Asset 的相对路径；拒绝绝对路径、`..`、远程 URL、`data:`、`javascript:`；未知路径显式缺失占位；`alt` 文本转义；不自动拉取远程图片（正式实现如需远程图必须经授权 / 代理 / CSP 评估）。
5. **代码高亮**：先设置 `code.textContent = token.text`，再调用 `hljs.highlightElement(code)`；highlight.js 自身输出仅包裹已转义的文本；语言不在 allowlist 时保持纯文本。
6. **标题 id / TOC / 锚点**：从渲染后的标题文本 slug 化并处理重复后缀；点击只做滚动 / 复制当前页 URL fragment。
7. **性能**：只对 viewport 内 / 可见文档渲染；长文档由 Runtime 256KB 上限在入口处截断；代码高亮按块进行；正式实现可缓存 token 化结果到文档 Revision；表格 / 代码块滚动容器限制宽度，不触发全页 reflow 扩散。

## 结论边界

- `marked` 解析 + DOM writer 的方案已经在当前产品中采用；本轮不是重写解析器，而是修复 Frontmatter 剥离缺陷、补齐渲染能力和交互。
- 原型 PDF 页是模拟资料页，不是 Markdown Renderer 能力；正式产品继续 PDF.js。
- 任何“支持 CommonMark / GFM”的声明都必须以复杂 fixture DOM 验证为准；原型已覆盖 95 项验收中的 `commonmark_gfm_reading` 组。
