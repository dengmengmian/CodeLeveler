# Runtime 错误提示本地化（Final 3）

## 结论

MindSpace 窗口（以及共享维护投影）不再把 Runtime/解析器/OS 英文诊断直接作为主文案。主文案由稳定结构化字段映射：`error_code`、资产 `availability`、Bridge `kind`、动作 `status`、解析 `parse_status`；未识别错误使用中性中文并保留原文在可展开「技术信息」里。未根据英文消息字符串做模糊匹配（`mindSpaceInactiveView` 也从 reason 正则改为结构化 `backend/enabled/initialized` 字段）。

## 实现

| 位置 | 改动 |
| --- | --- |
| `products/codeleveler/desktop/src/mindspace/errors.mjs`（新） | 纯映射：`localizeRuntimeError`、`availabilityLabel`、`visualErrorCopy`、`visionUnavailableCopy`、`describeActionResult`、`parseStatusLabel`、`parseStatusNotice`；返回 `{message, detail, code}`，raw 诊断只进入 `detail` |
| `products/codeleveler/desktop/src/mindspace/error-view.mjs`（新） | `appendTechnicalDetail` 折叠 `<details>技术信息</details>` 渲染；已加入 `src/main.cjs` 协议白名单（否则主窗口/独立窗口会 404） |
| `workspace.mjs` | `setBanner(tone,text,detail)`；动作失败按 Bridge `kind` 区分未发送/结果尚未确认/关闭/明确代码；动作结果按 `describeActionResult` 结构化中文；视觉更新/无视觉/导入错误、Inspector 资料提示；窗口 resize 重新计算 shell 断点（见下） |
| `reader-view.mjs` | 资料不可用/权限/缺失/变化/解析失败友好文案 + 技术信息；`parse_status` badge 中文化（`text_unavailable`→「无文本层」）；扫描 PDF 无文本层使用 OCR 说明而非失败提示；视觉模型不可用与视觉分析错误码映射 |
| `note-view.mjs` / `graph-view.mjs` / `review-view.mjs` / `home-view.mjs` / `mindspace-window.mjs` | 查询/保存/冲突/图谱/审核/状态/监视错误统一本地化；冲突文案按 `status=conflicted` 固定中文并保留技术原因；窗口初始化失败保留技术详情；deliver 错误保留 Bridge `kind` |
| `knowledge.mjs`（嵌入式维护投影） | 维护错误卡片、维护/操作 catch、状态/提案/重新评估/视觉更新、`settleMaintenance` 使用同一映射；banner 支持折叠技术信息 |
| `store.mjs` | `mindSpaceInactiveView` 只读结构化状态字段（`backend`/`enabled`/`initialized`），不再匹配英文 reason |
| 后端加性协议字段 | `UiMindSpaceAssetDetail.vision_unavailable_code`（`NO_VISION_MODEL_CONFIGURED` / `DEFAULT_MODEL_NOT_VISION`），并刷新 `schemas/runtime_event.schema.json`、`schemas/ui_session_snapshot.schema.json`（+8 行/文件） |
| 后端资产可用性 | `inspect_asset_storage` 用 I/O `ErrorKind` 分类权限错误：外部权限拒绝返回 `external_permission_denied`（不再并入 `external_missing`），managed 权限拒绝返回 `permission_denied`；其余不可读为 `external_unreadable`/`unreadable` |

## 文案映射（摘要）

| 结构化输入 | 主文案 |
| --- | --- |
| `availability=external_permission_denied` | 无法访问该资料（权限不足） |
| `availability=external_missing` | 原始文件已移动或不可用 |
| `availability=external_changed` | 原件内容与记录不一致 |
| `kind=not_sent` | 连接已中断，操作未发送；请重新连接后再试。 |
| `kind=outcome_unknown` | 操作结果尚未确认；系统不会自动重放，请刷新后确认。 |
| `kind=closed` | 应用正在关闭，操作未完成。 |
| `error_code=MODEL_NOT_CONFIGURED` | 当前没有可用的视觉模型 |
| `error_code=VISUAL_ASSET_UNAVAILABLE` / `VISUAL_ASSET_STALE` | 原始文件已移动或不可用 / 资料原件已发生变化，请重新读取后再试 |
| `error_code=VISUAL_PROVIDER_REJECTED` | 视觉服务拒绝了请求 |
| `error_code=VISUAL_REMOTE_RESULT_UNKNOWN` | 远端结果尚未确认（不写成失败/成功） |
| `status=conflicted`（动作/笔记保存） | 内容已发生变化，未覆盖任何一方；请基于最新内容处理。 |
| `parse_status=text_unavailable` | 该文件没有可提取的文本层，可直接阅读原件或使用 OCR（模型识别）；OCR 结果标注 model_derived。 |
| 未知原文（无结构化代码） | 按上下文中性中文（如「无法读取该资料」「暂时无法读取数据」），原文仅在「技术信息」 |

## 保留的关键提示（未删除）

未保存草稿、保存失败、CAS 冲突不覆盖、只读截断、OCR 为模型识别 / `model_derived`、来源未验证、遗忘/删除不可逆、Restore 影响范围与 displaced 保留、Cutover/回滚影响、Provider 上传授权与费用估算/未知、Runtime 断线重连、操作结果 Unknown 不自动重放。

## 验证

| 测试 | 结果 | 证据 |
| --- | --- | --- |
| Desktop 单测 `test/mindspace-errors.test.mjs`（8 tests + 原有 store 测试） | PASS（447/447） | `evidence/final-integration/validation/desktop-unit.log` |
| Rust 资产权限分类 `external_reference_permission_denied_is_distinct_from_missing` | PASS（red→green：初版错误返回 `external_missing`） | `r4_assets` 日志 / 报告 |
| Rust 视觉不可用码 `vision_unavailable_codes_follow_available_models` | PASS | `leveler-app --lib` |
| Protocol schema `schema_export` | PASS 3/3（加性字段同步） | `evidence/final-integration/validation/` |
| 真实 Electron closure：外部权限撤销/缺失/OCR 失败/无 Vision/未知超时 | PASS：`edge_external_permission_revoked`、`edge_permission_not_misreported_as_missing`、`edge_missing_external_original`、`edge_ocr_failure_state`、`edge_no_vision_model`、`review_unknown_timeout_state` | `evidence/final-electron/closure-evidence.json` |
| 真实 Electron visual：扫描 PDF 无文本层提示与 OCR 对照 | PASS：header「无文本层」、OCR 提示、`model_derived` 结果可见 | `evidence/final-visual/visual-evidence.json` |
| 真实 Electron attention：超时结果、断线后权威状态 | PASS：`attention_unknown_timeout_state`、`attention_unknown_not_auto_replayed`、`attention_authoritative_state_after_reconnect` | `evidence/final-integration/attention/attention-evidence.json` |

## 未覆盖

- 未知内部错误无法穷举触发，用纯单测锁定「中性文案 + 原文进入技术信息」；已知结构化错误均通过真实 Electron 验证。
- 维护页 `knowledge.mjs` 中部分旧状态字段（未被当前维护标签渲染）仍保留原样字符串存储，但展示路径已走统一映射；只对实际展示路径和 banner 做本地化，未重构整个旧页面。