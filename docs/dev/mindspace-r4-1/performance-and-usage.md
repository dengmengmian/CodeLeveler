# 资源边界、性能与用量观测

## 1. 资源边界

| 资源 | 边界 | 证据 |
| --- | --- | --- |
| PDF 输入 | ≤64 MiB | `render_pdf_page_png` 显式检查；测试 64MiB+1 输入拒绝 |
| PDF 页数 | ≤2000 渲染器硬上限；视觉请求默认 20 页、`all_pages` 硬上限 200 页 | PDF 测试 2001 页拒绝；app 预算测试范围超界拒绝 |
| 单页渲染 | max_edge 128..=2048（管线 1600），≤12,000,000 像素，PNG ≤20 MiB | 大页 100000×100000、宽页、非法 edge 测试；真实 PDF 渲染测试 |
| 图片输入 | ≤20 MiB、≤40MP、最长边 ≤2048、EXIF 剥离、透明白底合成 | `leveler-media` 既有 + 新增透明测试 |
| 任务预算 | 累计上传 32 MiB、累计 token 200,000、单页输出 4096、Provider 超时 180s | app 预算/校验测试；达到预算失败 `VISUAL_BUDGET_EXCEEDED` |
| 内存/临时文件 | 渲染/压缩全在内存；不写临时图片；SQLite 不存 base64 | `concurrent_renders_are_deterministic_and_leave_no_temp_files`；schema/审计检查 |
| 并发/取消 | 单 worker 去重、每分析取消 token、运行中取消不派发后续页；并发 4 渲染结果一致且无副作用 | app 取消测试、media 并发测试、真实 kill 测试 |
| 输出校验 | 输出 JSON ≤256KiB、文本/列表/元素长度上限、控制字符拒绝、只读单工具 | `r41_visual` 校验测试 |

**未单独测**：单页 CPU 渲染独立超时（未构造挂起渲染基准；资源维度由上述硬边界与 Provider 180s 超时约束）；32MiB/token 上限的大文件真实压力未压测（规划/执行前检查有测试）。

## 2. 真实用量（当次观测）

| 场景 | 调用/页 | 真实 tokens (input/output/cached/total) | 估算费用 micro-USD | 来源 |
| --- | --- | --- | --- | --- |
| R4.1 真实 provider 验收 | 3（图片 OCR / 扫描页 OCR / 理解+问题） | 1091/301/768/1392；1773/265/1536/2038；1126/594/768/1720 | 235 / 320 / 321 | `evidence/real-provider-r41.log` |
| 复杂样本真实评测 | 11 次（10 样本） | 合计 14770/8555/9216/23325 | 4428 | `evidence/visual-eval/scores.json` + raw |

- 上述为真实 Provider 响应中的 Usage；费用是按配置价格估算，未对账账单。
- R4.1 没有做 R5 的 10k 节点综合性能专项，也没有做全量模型成本基准；不声称组织器 token 已优化。
- 既有 R4 性能/成本基线仍见 `docs/dev/mindspace-r4/performance-and-cost.md`，本任务未改动 R4 组织器算法。
