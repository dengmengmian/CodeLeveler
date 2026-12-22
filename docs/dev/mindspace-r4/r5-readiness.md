# R5 Readiness / 后续边界

## 1. 本轮已就绪的基础

- 资产身份（`ast_`）、哈希原件的唯一真相源（state DB + Vault `Assets/`）、可重建派生索引（`asset_chunks_fts` 等）已分离；R5 做 OCR/视觉/高级检索时不需要改变身份或来源契约。
- 解析器接口返回统一 `ParsedDocument/ChunkOrigin/ChunkLocator`；OCR/视觉实现应作为新的 kind/origin 填入同一契约，不得伪造 page/文字。
- Observation/Proposal/Review/Commit Authority 复用既有 MKP 链路；模型只能经由宿主 Observation 引用证据；现有 schema gate 已拒绝模型自造 `asset_id/source_id/page`。
- Recall 已把文档片段作为不可信数据段落注入，位置/来源/可用性均来自宿主状态；R5 可在此扩展排序/预算而不改变信任边界。
- Forget/Tombstone/Suppression 已覆盖 hash 与文本指纹，未来派生内容（OCR 文本、图像描述）可复用 suppression 防止复活。

## 2. 已知 R5 候选（未实现）

| 候选 | 当前状态 |
| --- | --- |
| OCR（扫描 PDF/图片） | 未实现、NOT_TESTED；明确 `text_unavailable`/`metadata_only` |
| 视觉模型图片理解 | 未实现、NOT_TESTED；配置不启视觉能力，不伪装理解 |
| 图像/PDF 缩略图生成、页截图预览 | 未实现；当前 PDF 原件 `<embed>` / 图片原件显示 |
| 向量/语义混合检索 | 未实现；当前 FTS5+CJK 词法检索与文件名匹配 |
| 上传到外部 Provider 的显式许可工作流 | 未实现；当前仅发送宿主精选片段，原文件字节不离开本机 |
| 导入/解析异步取消 UI | 未暴露取消命令（`cancellation=NOT_EXPOSED`）；已覆盖中断复制恢复 |
| 资源加密/密钥管理 | 未实现；原文件为 Vault 普通文件，由 OS/权限保护 |
| 大批量导入/增量扫描文件系统 | 未实现；当前显式导入/登记外部引用 + 有界重定位扫描 |
| WebP 真实图形渲染、Windows/Linux Desktop | 未验证；解析器覆盖 WebP 头/尺寸，真机仅 macOS PNG/JPEG |

## 3. 不变量（R5 不得破坏）

1. 原件字节哈希是可用性/验证/去重/Forget 的根；派生索引可删重建，不得成为真相源。
2. 无实证不标 available/verified；缺失/改动/未授权必须显式投影。
3. 模型不得提供/生成 asset_id、source_id、页码或引用路径；宿主绑定证据。
4. 用户显式审批才提交知识；不自动把资料上传外部 Provider；凭据样式片段不发送。
5. Forget 先 tombstone + suppression；被遗忘资产不能通过导入/恢复/模型自动复活；共享原件不被连带删除（除非显式 Forget Asset）。
6. 保持 Runtime 架构边界：不新增第二套 Runtime/Memory Engine，不把 Coding 语义放入通用内核。

## 4. 需要产品决策后再进入 R5 的项

- 是否允许模型/Agent 通过受控接口读取/分析图片（当前仅用户显式操作与文本证据）。
- OCR 引擎选择/本地资源与许可证、是否需要用户确认后写派生文本。
- 大文件/异步任务模型（导入队列、取消、进度事件）及跨进程锁。
- 真实外部 Provider 数据出境策略与用户授权 UI。
