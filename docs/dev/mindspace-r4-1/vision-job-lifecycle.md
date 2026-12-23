# 视觉任务生命周期、幂等、取消与真实恢复

## 状态机

单一持久日志表 `asset_visual_analyses`（与 R4 同一 `state.sqlite`）：

`waiting_for_consent` → `pending` → `running` → `completed | failed | cancelled | unknown_remote_result | interrupted`；`completed` 历史行在后续 run 成功后变 `superseded`；`skipped_text_layer` 保留语义（实际规划在请求前跳过文本页并返回 `skipped_text_pages`）。

- 幂等键：space + asset + hash + page_identity + kind + provider + model + prompt/schema/options/question；`analysis_id` 确定性生成；相同配置完成请求复用，不重复调用 Provider；`reanalyze=true` 新 `run_index`。
- 任务标识：`operation_id` 可选（≤128 ASCII），`task_id` 由 operation/请求配置确定；任务行按页保持顺序。
- Provider 请求前设 `request_dispatched=true`；未派发取消 → `cancelled`；已派发后取消/超时/崩溃且无法确认 → `unknown_remote_result`，`remote_result_unknown=true`，**不自动重放**；重新请求必须显式 `allow_unknown_remote_retry`，并明确提示可能重复计费。
- 启动恢复：`running+dispatched` → `unknown_remote_result`；`running+未派发` → `interrupted`，有明确授权时恢复 `pending`；`completed` 但索引未同步 → 重同步；`pending` 已授权任务重新调度 worker。恢复由 `Application::recover_memory_captures` 调用 `recover_on_startup`。

## 真实 Runtime SIGKILL 恢复验收

测试：`products/codeleveler/leveler-cli/tests/mindspace_visual_runtime_kill.rs`（本次新增，真实构建二进制 `leveler serve --ready-json`、真实本地 socket/IPC、真实 state/index、脚本化本地多模态 HTTP Provider）：

1. 隔离 HOME/Vault 中导入真实 2 页扫描 PDF（`scanned-2pages.pdf`），发送 typed command 分析 pages 1,2；页 1 完成、页 2 收到请求并处于 `running + request_dispatched=true` 时（实际记录 `requests=2`）对真实 Runtime 进程发送 **SIGKILL**（`ManagedChild::kill()`，测试打印 pid/task/state）。
2. 重启 Runtime；恢复把页 2 置为 `unknown_remote_result`，页 1 保持 `completed` 且原结果/索引保留；等待后 mock 请求数仍为 2（无自动重放）；页 2 无结果、无 chunk；搜索页 1 命中一次且 `page_number=1`。
3. 显式 `allow_unknown_remote_retry=true` 重新请求 page 2；完成后两页各 1 个 OCR chunk（共 2），搜索页 1 与页 2 各命中一次，页码正确、无重复 source/chunk。
4. 另导入 `scan-zh-p1.pdf` 发起在途视觉请求，进入 running/dispatched 后发送 `ForgetMindSpaceAsset`；等待 4 秒延迟 Provider 响应返回后再断言：分析行已清理、搜索不到 `FORGOTTEN_MUST_NOT_REAPPEAR_555`、其他资产结果保持；过期写回被拒绝。
5. 该测试在本次候选上 PASS（日志见 `evidence/candidate-validation.log` / 最终验证记录）。

## 取消与并发

- `CancelMindSpaceVisualAnalysis`：等待/待授权行直接 `cancelled`；运行行写 `cancel_requested` 并触发进程内每分析 CancellationToken；已派发无法确认结果按 unknown 处理，不称为“已退款/无费用”。
- worker 去重：进程内 `try_claim_visual_task(space:task)` 保证单 worker；完成后再次检查 pending 防丢队列。
- 测试覆盖：`visual_schema_retry_provider_failure_and_recovery_are_explicit`（Schema 重试、Provider 拒绝、状态恢复）、`visual_requires_consent_then_sends_real_image_and_indexes_result`（去重、取消、重分析、unknown 重试、理解）、`visual_request_validation_and_budgets_are_explicit`（越界/预算）、真实 kill 测试与 CLI 取消测试。
