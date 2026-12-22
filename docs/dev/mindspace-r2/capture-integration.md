# Capture Integration

## 1. 复用边界

- 队列/游标/租约/失败重试/恢复/确定性 job id 全部来自 `leveler-memory::CaptureStore`，没有复制第二套状态机。
- R2 通过 `CaptureScopeLayout` 参数化：
  - `LegacyV2` + `legacy_projection=true`：原 `CaptureStore::open()` 默认路径，行为与旧测试不变。
  - `MkpV1 { space_id }` + `legacy_projection=false`：MindSpace 使用独立 `CaptureStore` 根 `state_path/capture/<space_id>/`，独立 `memory_state.sqlite` 位于该根下；inbox 仍为 `observations/_inbox`；不生成/不收敛 `MEMORY.md` 与 legacy index。
- MindSpace 捕获文件的 frontmatter 为 `capture_format: "mkp-observation-1"`、`mkp_version: 1`、`mkp_space`、`schema_version: 2`、`type/topic_hint/keywords/aliases/session_id/from_turn/through_turn/extraction_model/prompt_version/created_at/job_id/observation_ordinal/observation_count/statement/body`（`statement`/`body` 为 JSON 转义字符串/null）。

## 2. 真实 Session 接入

1. 每个 settled top-level turn（`memory_after_turn`）在 MindSpace 为唯一后端时调用 `MindSpaceRuntime::after_turn`；不再调用 legacy `enqueue_missing`/legacy capture worker。
2. 首次使用某 Session 的 MindSpace cursor 时，跳过更早历史只捕获最新 settled eligible turn；后续 turn 连续入队，避免把启用前历史回填。
3. 复用 `memory::capture::extract_range`（同一 transcript 预算/模型强制工具/脱敏/超时）与 `sanitize_capture_outcome`；失败通过同一 `fail_lease`/`release_cancelled` 语义回收。
4. Capture commit 后立即把 MKP 文件导入 MindSpace state：
   - `Source`: `kind=agent_session_turn`，`locator` 含 `session_id/job_id/from_turn/through_turn/ordinal/observation_count/capture_file`（相对路径，不写本机绝对路径）；`evidence_level=claimed`；`verification_note` 明确“未独立验证”；`status=active`；`content_hash` 为完整 MKP 文件 hash。
   - `Observation`: `status=pending`；statement/body 再次经 session secret 投影并做 `ensure_no_secret` 拒绝；`content_hash` 绑定 statement+body；`origin` 保留 job/session/range/ordinal/model/prompt_version/source_id。
   - ID：`src` 由 space/job/range 确定性生成，`obs` 由 source seed+ordinal 生成；同一文件重复导入为 `Existing`，不覆盖已存在状态（尤其不覆盖 forgotten/proposed）。
5. 崩溃窗口：
   - commit 后/import 前：启动恢复、Capture worker 收尾与 Dream 前均扫描 inbox 并幂等导入。
   - import 后/claim 前：Dream claim 快照按 lease observation 文件加载；文件缺失/变更按 consolidation 冲突处理。
   - Dream 外部计划完成时 `complete_external_plan` 归档 observation 文件并移除 inbox 源文件；reconcile 清理完成窗口遗留。

## 3. 验证

- `leveler-memory`：自定义 layout/MKP 渲染/恢复元数据单测；外部计划归档测试。
- `mindspace_integration::capture_dream_proposal_commit_and_cross_session_recall_closed_loop`：真实 Application+Mock Provider 全链路，断言 capture 文件被归档、Observation 状态 `proposed`、Source `claimed`。
- `restart_recovery_imports_committed_capture_and_dreams_durable_inbox`：模拟 commit 后未 import，调用 `recover_memory_captures` 恢复导入并触发 Dream。
- `default_disabled_mindspace_keeps_legacy_memory_and_creates_no_state` / `enabled_without_initialized_space_fails_closed_without_legacy_fallback`：开关与隔离。
- 真实 DeepSeek App/Product 验收中 Capture 真实模型调用成功并产生 Observation。

## 4. 边界/未声称

- 未实现 R4 多模态/附件摄取；Capture 仍基于文本 transcript。
- MKP staging file 仍位于 MindSpace state 根而不是 Vault；Vault 正文只经 Commit Authority 写入。
