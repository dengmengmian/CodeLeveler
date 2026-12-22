# Document Parsers（R4）

解析器为独立适配层 `capabilities/leveler-mindspace/src/parse.rs`，输入是已验证原件的 bounded bytes，输出 `ParsedDocument`，不写 Vault/state，不访问网络，不执行宏/脚本/外链。`PARSER_VERSION = r4-parser-1`；解析器 panic 通过 `catch_unwind` 转为明确 `Failed`。

## 1. 格式识别（`detect_kind`）

- PDF：`%PDF-` magic；声明 `.pdf` 但无 magic 拒绝。
- 图片：PNG `\x89PNG\r\n\x1a\n`、JPEG `FF D8 FF`、WebP `RIFF....WEBP`；声明图片扩展但 magic 不符拒绝。
- DOCX：ZIP magic 且声明 `.docx`（或含 `word/document.xml`）；非 DOCX ZIP 拒绝。
- TXT：声明 `.txt`。
- 其他类型在导入前拒绝；不会悄悄当作未知文件存储。

## 2. PDF（`lopdf` 文本层）

- 限制：原件 ≤ 64 MiB；最多解析 `MAX_PDF_PAGES = 2000` 页；每页解压上限 8 MiB（防止解压炸弹）；损坏 PDF 明确 `Failed`；加密 PDF 明确 `Failed`（不自动获取密码）。
- 逐页 `extract_text_with_limit`；保留真实 `page_number`；按页生成 chunk（`MAX_CHUNK_CHARS=2000`，总 chunk ≤512，总字符 ≤4,000,000；超限 `Partial` 并记录 warning）。
- 无文本层/扫描 PDF：所有页无可提取文本 → `text_unavailable`，`parse_error` 明示 “no extractable text layer; ... OCR is not enabled”；不虚构文本或页码。
- 部分页无法解码：`Partial` + `failed_pages` 元数据 + warning；全部失败 → `Failed`。
- 文本规范化：`NFKC` 兼容规范化（仅派生搜索文本，原件字节不变），CJK 部首兼容字映射到统一表意文字（如 `⻚→页`），并合并嵌入字体常见的逐字形断行片段，得到可读中文页面文本（真实 cupsfilter + PingFang 子集 PDF 已验证）。
- 多栏/表格阅读顺序不确定性：当前仅输出文本层顺序，不声明版面还原正确；文档与 acceptance 明确该限制。

## 3. DOCX（OOXML）

- 仅读取 `word/document.xml`；ZIP 安全限制：条目数 ≤ 2048、声明解压总量 ≤ 64 MiB、单 XML ≤ 16 MiB，读取使用 `take` 二次限制，防压缩炸弹。
- 拒绝：绝对路径、`..`、NUL 等不安全条目名；含 `vbaProject.bin` 的宏文档；缺少 `word/document.xml`。
- 提取：段落顺序、`w:pStyle` Heading/Title 标记（`docx_heading` + headings 元数据）、普通段落 `docx_paragraph`、表格按行 `docx_table_row`（单元格以 ` | ` 连接，text 带 table/row 定位）。
- 定位：`paragraph_index` / locator `{kind, paragraph}` 与 `{kind:"docx_table_row", table, row}`；**不伪造页码**（page_number 始终为 None）。
- 不解析图片/嵌入对象/外部关系/域代码执行；复杂排版、页眉页脚、文本框、批注未提取，范围限制在文档说明。
- 真实 DOCX fixture 用 macOS `textutil -convert txt` 交叉验证可读。

## 4. TXT

- 编码：UTF-8（含 BOM）、UTF-16LE/BE（BOM）；严格 UTF-8/UTF-16 校验；非法编码不替换字符，保存原件并 `Failed` + 明确编码错误（原始 bytes 保留）。
- 规范化投影：换行 CRLF/CR→LF；按行分块（chunk ≤2000 chars / 总 512 chunks / 4M chars，超限 `Partial`）；locator `{kind:"text_lines", line_start, line_end}`（1-based 行号），不伪造页码或段落。
- 元数据：encoding、line_count、normalized_chars、chunk_count、extraction_truncated。

## 5. 图片

- 只解析格式头尺寸（PNG IHDR、JPEG SOF、WebP VP8X/VP8/VP8L）；不完整/非法头明确 `Failed`；不执行图像解码或 OCR。
- `parse_status = metadata_only`；元数据记录 `format/width/height/preview_supported/understanding=not_performed/ocr=not_performed`。
- 不生成文本 chunk；检索仅文件名匹配；原件预览由 Desktop 使用真实 bytes（详见 image-processing.md）。

## 6. 解析限制汇总

| 能力 | 状态 |
| --- | --- |
| 文本层 PDF 英文/中文提取 | PASS（真实 cupsfilter PDF 与单元 fixture） |
| 扫描 PDF / OCR | NOT_TESTED（未实现 OCR；显式 `text_unavailable`） |
| 加密/损坏 PDF | 显式拒绝/失败（PASS 行为） |
| DOCX 段落/标题/表格 | PASS |
| DOCX 完整分页/图片/页眉页脚/批注 | 未实现/不支持（明确披露） |
| TXT UTF-8/UTF-16/非法编码 | PASS |
| 图片格式/尺寸/哈希/预览 | PASS（WebP 真实 GUI 渲染未单独验收） |
| 图片 OCR / 视觉理解 | NOT_TESTED（未实现；Provider vision=false） |
