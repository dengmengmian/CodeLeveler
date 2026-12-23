# PDF 页面渲染与视觉路由

## 渲染器

- 依赖：`leveler-media` 新增 `hayro = "=0.5.0"`（纯 Rust，Apache-2.0 OR MIT，无 unsafe、无平台库；0.6+ 需要更高 Rust 工具链因此固定 0.5.0）。
- 入口：`render_pdf_page_png(bytes, page_number, max_edge)`，页码来自 PDF 1-based 页序，由宿主传入并回传 `page_number/page_count`；PDF outline 提取（`mindspace::parse::pdf_page_outline`）也使用真实页序，不信任模型声明页码。
- 边界（实测常量和测试）：
  - 输入 PDF ≤64 MiB；页数 ≤2000；
  - 输出 max_edge 128..=2048（视觉管线使用 1600）；像素数 ≤12,000,000；PNG ≤20 MiB；
  - 加密/损坏/无页/越界（包括 page 0）/非法 max_edge 全部明确错误；
  - 渲染包裹 `catch_unwind`，异常转为 `VISUAL_PDF_RENDER_FAILED`；
  - 输出再解码校验 PNG 宽高与元数据一致。
- 本次补强修复了 `page_number == 0` 曾因 `saturating_sub` 被当作 page 1 的边界缺陷；新增测试锁定。

## 本次新增/保留的资源边界测试（`leveler-media/src/pdf_render.rs`）

| 测试 | 覆盖 |
| --- | --- |
| `renders_real_text_pdf_page_with_bounded_png` | 真实中文 PDF（`manual-zh.pdf`）页 1 渲染，含非白像素，尺寸受 max_edge 约束 |
| `refuses_out_of_range_and_corrupt_pdf_explicitly` | page 3/2 越界、max_edge=64、损坏 PDF 明确失败 |
| `bounds_large_pages_rejects_too_many_pages_wrong_edge_and_oversized_input` | 100000×100000 大页被限到 ≤1600px/≤12MP；宽页最长边受限；2001 页返回 `TooManyPages`；多页 1-based 身份；page 0/越界/非法 edge/64MiB+1 输入/空字节全部拒绝 |
| `encrypted_pdf_is_refused_explicitly` | 最小加密 PDF 返回 `Encrypted` |
| `concurrent_renders_are_deterministic_and_leave_no_temp_files` | 4 线程并发渲染结果逐字节一致、无临时文件副作用 |
| `vision_processing_flattens_transparent_pixels_onto_white`（lib 内） | 透明 PNG 视觉预处理合成白底，原件不变 |

应用层预算：默认 20 页/请求、`all_pages` 硬上限 200 页、任务上传 32 MiB、任务 token 200k；`visual_request_validation_and_budgets_are_explicit` 验证越界请求在规划阶段拒绝；取消集成测试验证 running 中取消不会发送后续页且已发送页标记 unknown_remote_result/不自动重放。

**未单独自动触发**：单页 hayro 渲染的独立超时（当前由输入/f页数/像素/字节/输出边界和 180s Provider 超时约束；未构造能让纯 CPU 渲染卡死的合法 PDF 基准）。该路径标记为“资源受限由显式界限覆盖、独立超时未单测”，不宣称实测超时。

## PDF 路由

- 图片资产：单一身份 `image`。
- PDF：`pdf_page_outline` 逐页判断文本层；`kind=ocr` 自动跳过有可靠文本层的页并回传 `skipped_text_pages`，保留 R4 本地提取；有文本层页可作为 `understand` 补充视觉理解，不替换原文本。
- 真实混合 PDF 评测（`mixed.pdf`）：页 1 文本层被跳过（`skipped_text_pages=[1]`），页 2 纯扫描页渲染后视觉 OCR 完成并写入 page 2 索引；两页分别可搜索且 `origin` 为 `extracted_text`/`ocr`。
- 真实扫描多页 PDF（`scanned-2pages.pdf`）：两页均渲染+视觉识别，宿主 page 1/2 与内容一一对应。
- **NOT_TESTED**：超大真实 PDF（数百页/接近 32MiB 上传档）长时间压力；渲染器独立超时；原生多模态 PDF 直传（本任务明确优先页面渲染）。
