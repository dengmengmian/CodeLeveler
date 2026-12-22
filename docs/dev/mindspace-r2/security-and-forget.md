# Security, Privacy & Forget

## 1. 威胁/边界矩阵

| 风险 | 实现 | 证据 |
| --- | --- | --- |
| 模型输出伪造证据、越界路径、未知字段、自升 risk | Dream schema `deny_unknown_fields`；证据必须属于本 lease claimed 批次且状态非 forgotten/rejected；路径禁止绝对/`..`/反斜杠/非 `.md`；模型 риск 字段被拒绝；风险由宿主按路径计算；标题/类型/长度校验；max 16 proposals；输出 token 预算 clamp | 单测 `model_plan_rejects_model_supplied_risk_and_unknown_fields`、`normalize_plan_rejects_fabricated_evidence_and_out_of_bounds_paths` |
| 敏感凭据进入状态/Vault/日志 | Capture outcome 已有 `sanitize_capture_outcome`；MindSpace import 再 `sanitize_model_visible`+session scrub+`ensure_no_secret`；Dream payload/输出/candidate 再投影/拒绝；测试 canary 不出现在 Observation 文件、SQLite 状态文件、archive | `captured_secret_shapes_are_redacted_before_state_and_vault_storage`；R1 secret tests |
| Prompt Injection | recall brief 显式 untrusted-data 框定、要求仅引用；不执行 memory 文本；Host 不因 memory 文本发起工具/写文件；归档/删除节点排除；模型无直接 Vault 文件写权限 | `recalled_memory_is_framed_as_untrusted_data_and_archived_nodes_are_not_injected` |
| 模型/文件工具直接写受管 Vault 或 host state | `MindSpaceVaultPolicy` 实现 `MemoryAccess` 并挂在 ToolContext：Vault 写拒绝并提示走 Proposal/Commit Authority；state 读/写拒绝；legacy memory 读/写拒绝；即使 FullAccess 文件工具也受此 policy 约束 | `file_tools_cannot_directly_write_managed_vault_even_in_full_access`（真实 `write` 工具调用，断言无文件/无 Node、返回 write-protected） |
| 证据等级伪造 | Capture 产生的 Source 固定 `evidence_level=claimed`，`verification_note` 明示未独立验证；Dream 生成的 Node `mkp_trust=claimed`；无模型可写 evidence_level/trust 的通道 | 闭环测试断言 Source `claimed` / Node `Claimed`；R1 EvidenceLevel 枚举测试 |
| Forgotten 内容复活 | R1 tombstone/suppression + R2：Node forget 记录全文与各行 `normalized_text` 指纹；import 检查 statement/body/source_id/content_hash 指纹后跳过；create_proposal 检查路径和 Write/Patch 文本指纹；Dream normalize 检查 suppression；拒绝 Proposal 的 suppression 对重新生成的 node id 稳定 | `forgotten_content_is_not_resurrected_by_later_capture_or_proposal`；`rejected_suppression_applies_before_a_later_plan_can_recreate_it`；R1 forget_safety 6 项 |
| 人工编辑被覆盖 | R1 CAS exchange + base revision/hash + intent 崩溃三分支；R2 Dream 绑定宿主 base revision/hash；冲突保留用户字节并标 `conflicted` | `approved_update_proposal_conflicts_with_human_edit_without_overwriting`；R1 proposal_commit 9 项 |
| 审批伪造/重放 | CLI approve/reject 可选 `--hash` 校验并调用 R1 `decide_proposal`（content_hash 绑定、状态机、幂等、并发审批 fencing）；Proposal 创建/审批/应用分离 | CLI 测试错 hash 拒绝；R1 concurrent_approvals / approval_application_separated |
| 崩溃窗口假成功/重复 | CaptureStore layout/MKP 恢复；ConsolidationStore external plan 持久化+无模型恢复；Commit intent 恢复；observable activity/errors | 恢复测试、R1 crash_recovery 3 项 |
| 遗忘观察标记 | forget Obs 无直接 target；Node/Source forget 后重新捕获被抑制；状态/索引清理由 R1 forget 保证 | 上述测试 + R1 forget_safety |

## 2. 已知残余风险（不得视为已解决）

1. **FullAccess Shell**：模型在 FullAccess 下运行 `shell_command`，OS 允许时可写 Vault 路径，本策略只拦截 read/write/edit 文件工具；非 Full 模式由 sandbox/权限边界约束工作区外写入。R2 未在 shell 层解析路径；若需 shell 级强制，应在沙箱/execution 层对 Vault 做 deny mount/路径隔离（跨层改动未授权）。Shell 直接写 Vault 后会被 R1 reconcile 识别为 external edit，但不经 Proposal 审批。
2. **跨进程直接 exchange**：R2 修复了同进程多线程 CAS 锁；不同进程绕过 ScopeLease 直接调用 `exchange::write_prepared` 的竞争不在本轮保证内（生产提交路径共用 ScopeLease）。
3. **模型 Prompt Injection 的行为层**：Host 框定与权限边界已实现，但无法证明任意真实模型不会被文本注入影响输出内容；安全结论以 Host 不执行未授权动作、不写 Vault 为准。
4. **CLI legacy `/memory remember`**：在 MindSpace 启用时旧 CLI `leveler memory ...` 仍操作旧目录（默认关闭保持兼容）；未在 R2 路由到 MindSpace（R3 UI/命令统一时处理）。
5. **附件/图片**：R2 未引入多模态摄取；不宣称图片理解/OCR/附件隐私策略。
