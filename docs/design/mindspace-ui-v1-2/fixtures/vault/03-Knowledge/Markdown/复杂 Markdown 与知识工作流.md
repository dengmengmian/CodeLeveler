---
mkp_version: 1
mkp_space: sp_demo_codeleveler
mkp_node: nd_demo_complex
mkp_type: note
mkp_title: "复杂 Markdown 与知识工作流"
mkp_status: active
mkp_created: 2026-12-18T09:30:00Z
mkp_updated: 2026-12-24T12:00:00Z
# 自定义属性与注释在编辑、源码与保存后必须保持原样
author: "麻凡"
tags: [Markdown, GFM, 知识管理]
summary: |
  这是一篇用于验证 Markdown 阅读、Live Preview 编辑与完整源码三种模式的综合样例。
  它同时包含 Frontmatter、长表格、代码块、图片、Wikilink 与来源引用。
custom-review-state: draft
mkp_relations:
- id: rel_demo_supports
  type: supports
  target: MindSpace 设计原则
  status: active
mkp_sources:
- asset: Agent 系统设计手册.pdf
  page: 12
---
# 复杂 Markdown 与知识工作流

这是一篇真正复杂的 Markdown 技术笔记：中文与 English 混排，包含 **加粗文本**、*斜体*、~~删除线~~、`inline code`、[CommonMark 规范](https://commonmark.org/)、[[MindSpace 设计原则|设计原则]]，以及一个故意不存在的 [[尚未创建的笔记]]。同一份原文在阅读、Live Preview 与完整源码三种模式间切换，不生成第二份内容。

> 好的知识编辑器应该让人忘了“模式”本身。
>
> 阅读时像文档，写作时像纸面，查看源码时仍然看到完整的原始 Markdown。

阅读中的产物关系见 [产品架构](01-Projects/CodeLeveler/产品架构.md)。原始依据是 [[Agent 系统设计手册.pdf]] 的第 12 页，也可以用标准链接打开 [资料附件](sample-assets/sample-notes.txt)。跳转到本文的 [表格与长内容](#表格与长内容)，或者从 [代码块示例](#代码块示例) 继续。

## 标题层级与段落

### H3 · 排版

#### H4 · 小标题

##### H5 · 更小的标题

###### H6 · 最末级标题

段落内的软换行只作为普通换行显示：
这一行紧接上一行。硬换行用两个空格结尾，下一行才会换行：  
这一行是硬换行后的第二行。

特殊字符与安全边界：`<script>alert('x')</script>` 不会执行，`<div>raw html</div>` 只作为文本显示；HTML 实体 `&amp; &lt; &gt;` 正确解码；反斜杠转义 \*不强调\*。中文标点、英文引号、口字旁“囗”、Emoji 🧭 与全角符号 ！？：；都保持自然。

### 嵌套列表与任务清单

- 一级无序列表
  - 二级无序列表
    - 三级列表项，含 `行内代码`
      1. 有序列表第一项
      2. 有序列表第二项
  - 另一个二级列表项
- 一级列表第二项
  - [x] 已完成的任务
  - [ ] 尚未完成的任务
  - [x] 带 **强调** 的已完成任务

1. 第一步：阅读
2. 第二步：编辑
   1. 嵌套有序项 A
   2. 嵌套有序项 B
3. 第三步：回到阅读验证同一份原文

### 引用与分隔线

> 一级引用：证据始终来自可追溯的来源。
>
> > 嵌套引用：模型生成的内容必须标注 `model_derived`，不能冒充原文。
>
> - 引用中的列表
> - 仍然保持引用样式

---

## 代码块示例

下面是一段带语言标识的 Rust 代码。阅读模式应显示语法高亮、语言标签和复制按钮；Live Preview 中仍可逐行正常编辑；完整源码模式保留原始围栏。

```rust
use std::path::PathBuf;

#[derive(Debug, Clone)]
struct NoteIdentity {
    path: PathBuf,
    revision: u64,
    content_hash: String,
}

fn can_commit(current: u64, expected: u64) -> bool {
    // CAS：只有当基线修订仍与当前一致时才允许写入。
    current == expected
}

fn main() {
    let note = NoteIdentity {
        path: PathBuf::from("03-Knowledge/complex-markdown.md"),
        revision: 7,
        content_hash: String::from("sha256:demo"),
    };
    println!("{note:?} -> {}", can_commit(note.revision, 7));
}
```

JavaScript 代码块同样需要正确处理模板字符串、正则与注释：

```javascript
const parseWikilink = (raw) => {
  const match = /^\[\[([^\]|#]+)(?:#([^\]|]+))?(?:\|([^\]]+))?\]\]$/.exec(raw);
  if (!match) return null;
  const [, target, anchor = null, alias = null] = match;
  return { target: target.trim(), anchor, alias: (alias ?? target).trim() };
};

const examples = ['[[产品架构]]', '[[产品架构#目标|架构目标]]'];
console.log(examples.map(parseWikilink));
```

```text
Capture → Dream → Proposal → Approval → Commit
                               ↓
                       Vault + 搜索索引
```

## 表格与长内容

短表格用于验证 GFM 对齐、内联格式与单元格里的代码：

| 能力 | 阅读模式 | 编辑模式 | 关键约束 |
| --- | :---: | :---: | --- |
| CommonMark / GFM | ✓ | ✓ | 同一份 Markdown 原文 |
| 代码高亮与复制 | ✓ | Live Preview | 不把 HTML 当权威内容 |
| Wikilink 跳转 | ✓ | 可编辑原文 | 不存在的目标必须可见 |
| Frontmatter | 摘要折叠 | 字典行可编辑 | 未触碰字节保持原样 |

下面是一张宽度超过内容列的长表格：它应该在自身容器内横向滚动，而不是把整个页面撑宽，也不能挤压 Inspector。

| 编号 | 场景 | 输入 | 预期结果 | 约束 | 证据 | 备注 |
| --- | --- | --- | --- | --- | --- | --- |
| 01 | 超大表格 | 8 列 × 8 行 | 仅在表格容器内横向滚动 | 页面宽度不变 | DOM overflow 测量 | 无横向页面溢出 |
| 02 | 长链接 | 一个连续 120 字符的 URL | 在列内换行或滚动 | 不撑破布局 | 截图与宽度测量 | 链接仍可点击 |
| 03 | 超长代码行 | 180 字符的单行 Rust | 代码块内部横向滚动 | 不改变正文列宽 | scrollWidth 检查 | 代码不折行 |
| 04 | 图片缩放 | 1200 × 680 PNG | 等比适应列宽 | 点击可放大查看 | 图片 naturalWidth | 不拉伸变形 |
| 05 | 嵌套列表 | 三层无序 + 两层有序 | 缩进清晰 | marker 不重叠 | 视觉对照 | 中英文混排 |
| 06 | 任务清单 | 已完成 / 未完成 | 只读复选框正确 | 不伪造完成状态 | DOM checked | 后续可在编辑中处理 |
| 07 | 引用嵌套 | 两层 blockquote | 边框层级可辨 | 不丢失内容 | 视觉对照 | 含列表 |
| 08 | 链接解析 | 相对链接、附件、外部链接 | 各走对应打开路径 | 阻止危险协议 | 点击测试 | `javascript:` 被拒绝 |
| 09 | 特殊字符 | HTML 标签与实体 | 标签按文本显示 | 不执行脚本 | DOM 检查 | 无 innerHTML 注入 |
| 10 | 中文输入 | 拼音组合输入 | 不中断、不重复 | IME 结束后才更新 | 输入验证 | 克隆/删除不丢字 |
| 11 | 主题切换 | Light ↔ Dark | 所有元素可读 | 不重置文档 | 截图对照 | 同步编辑器 |
| 12 | 小窗口 | 960 × 600 | 内容列优先 | 面板可覆盖展开 | 截图与宽度 | 无横向溢出 |

## 图片与附件

![知识流动示意图](sample-assets/knowledge-flow.png "从 Capture 到 Commit 的知识流动")

图片应保持原始纵横比，带替代文本与图注，点击后在原型内放大查看；图片文件本身来自本地 `sample-assets/`，不依赖任何远程地址。

- 内部资料：[[Agent 系统设计手册.pdf]]（PDF 阅读器演示）
- 标准附件链接：[示例文本](sample-assets/sample-notes.txt)
- 不存在的图片：![缺失的图片](sample-assets/missing.png) 应显示明确占位，而不是静默消失。

## 很长的段落

知识工作区的第一目标不是“堆叠功能”，而是让阅读、写作、核查与关联形成连续动作。用户打开一篇笔记时，应该立刻看到正文并直接开始输入；Frontmatter 只是折叠在标题下方的 Properties，不会以原始 YAML 的长段文字冲到正文前面。当用户需要检查或修改属性时，可以展开 Properties；遇到无法安全内联编辑的多行 YAML 时，界面应该保留原始字节并引导到完整源码模式，而不是重新序列化整块 YAML、改变引号或丢失注释。阅读模式下，标题、段落、引用、列表、任务清单、表格、代码块、链接、图片和双链都由成熟的 Markdown 解析器处理；所有不支持的扩展语法（例如本样例中不启用的数学公式 `$E=mc^2$`、Mermaid 或脚注）必须是明确的后续能力，不能用看似支持的正则拼接冒充。最后，所有修改必须和现有 Runtime 的 Revision / CAS / KnowledgeCommitAuthority 对齐：原型只演示交互与状态，不写入真实 Vault。

## 相关笔记

- [[MindSpace 设计原则]]
- [[产品架构]]
- [[Properties 与无损 Frontmatter]]
- [[混合语言排版样例]]

