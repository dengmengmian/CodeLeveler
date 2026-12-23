# 真实视觉模型验收（R4.1.10）

## 1. 环境

- 真实 Provider 配置：本机既有 `~/.leveler/config.toml` 中 DeepSeek OpenAI-compatible 路由；`DEEPSEEK_API_KEY` 从环境注入（不落盘、不进日志），模型 `deepseek/deepseek-v4.1-flash-1214`（目录 `deepseek-flash`，`vision: true`，已配置输入/输出/缓存价格）。
- 测试文件（`docs/dev/mindspace-r4-1/fixtures/`，均为自建非私有内容）：
  - `text-zh-p1.png`：由 `manual-zh.pdf` 第 1 页用 `sips` 渲染得到的 RGBA PNG，透明底（用于验证透明合成白底修复前的真实黑图问题已消失）；SHA-256 见 `fixtures/manifest.json`。
  - `scan-zh-p1.pdf`：由上述 PNG 转换的纯图片 PDF（无文本层，无 `BT` 文本对象）；SHA-256 见 manifest。
  - `manual-zh.pdf`：R4 已有中文文本层 PDF（验证文本层页跳过视觉 OCR）。

## 2. 自动化真实测试

测试文件：`products/codeleveler/leveler-app/tests/mindspace_visual_real_provider.rs`（`#[ignore]`，显式运行 `--ignored`）。流程：真实配置/模型目录 → 创建隔离 MindSpace → 导入 PNG/扫描 PDF → `consent:false` 规划（验证不发送）→ 显式授权 → 真实 Provider 多模态请求 → 校验结果、真实 Usage/费用、来源/页码/模型派生标记、原文关键词搜索。

运行命令（工作目录为 worktree）：

```bash
cargo test -p leveler-app --test mindspace_visual_real_provider -- --ignored --nocapture
```

证据日志：`evidence/real-provider-r41.log`（`test result: ok. 1 passed`）。

### 实测结果（2026-12-23）

| 场景 | 状态 | 实际输出要点 | 真实 Usage | 估算费用 |
| --- | --- | --- | --- | --- |
| 图片 OCR（`text-zh-p1.png`） | `completed`，`model_derived=true` | `visible_text = "部署手册 第一页 部署窗口 ALPHA_R4_PDF 在 2026 年生效"`，`has_readable_text=true`，`answer=None`（OCR 请求丢弃模型多余回答字段） | input 1091（cached 768）/ output 301 / total 1392；latency 3086 ms | 235 micro-USD |
| 扫描 PDF OCR（`scan-zh-p1.pdf` 第 1 页，纯渲染 PNG 发送） | `completed`，`page=Some(1)` | 文本同为 `"部署手册 第一页 部署窗口 ALPHA_R4_PDF 在 2026 年生效"`，与 PNG 源一致 | input 1773（cached 1536）/ output 265 / total 2038；latency 2987 ms | 320 micro-USD |
| 图片理解（`kind=understand` + 用户问题） | `completed` | `visible_text` 原文正确；`visual_description` 描述为白色页面左上角一行黑色文字、其余空白；`answer` 依据可见文字回答页面内容 | input 1126（cached 768）/ output 594 / total 1720；latency 4544 ms | 321 micro-USD |

说明：

- 费用为按配置价格的估算（micro-USD），不是 Provider 账单；未对真实账单做对账，不能宣称与账单完全一致。
- 测试证明真实 Provider 接受了宿主生成的 base64 PNG 图片块（OpenAI Chat `image_url` data URI），并返回符合统一 Schema 的真实视觉结果。
- 首次开发运行观察到：`sips` 渲染的透明 PNG 被模型一致描述为“全黑图片”；修复为预处理阶段将透明合成白底 PNG 后复测通过（保留为长期回归约束）。
- 首次开发运行还观察到：真实模型在 OCR 模式下额外填充可选 `answer` 字段；按契约 OCR 请求丢弃该字段而非拒绝合法 OCR 结果，复测通过。

## 3. 范围与边界

- 该验收覆盖真实视觉模型的能力有效性与端到端数据路径；不包含真实计费账单核对、不包含全部模型/协议矩阵、不包含图片尺寸/大文件压力测试（预算逻辑由单元/集成测试覆盖）。
- 未放宽权限：任务在隔离临时目录与测试配置下运行，未替换 `/opt/homebrew/bin/leveler`，未推送/发布。
