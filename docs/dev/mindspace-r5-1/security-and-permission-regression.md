# 安全、隐私与权限回归（R5.1）

## 结论

R5.1 未降低任何既有安全/权限保证；新增的 Backup/Restore/Cutover/Usage Runtime 命令与 Desktop IPC 均在既有权限/身份边界内实现。最终回归结果见 `full-regression-report.md`（本文件定义覆盖维度与本次新增验证）。真实外部攻击（真实 Obsidian 注入、真实恶意文档 OCR 注入对抗样本）未在真实 Provider 上跑对抗样本，确定性/产品验证覆盖不伪造为真实攻击测试。

## 新增攻击面与边界

| 攻击面 | 处理 | 证据 |
| --- | --- | --- |
| Desktop IPC 新命令 | `security.cjs` 白名单 + 严格字段/类型/长度；direction 必填枚举；backup_id 正则 `^[A-Za-z0-9_-]{1,96}$`；timestamps RFC3339≤64；unknown/extra keys 拒绝；session 必须匹配 envelope | `desktop/test/security.test.mjs`（422 tests PASS）；`tools/...` 实际 lint/typecheck PASS |
| Runtime bridge 边界 | `desktop_bridge.rs` 独立复核 query_id、space id、backup id、timestamp 解析；不支持命令直接拒绝 | 单测/编译；`desktop_bridge` 既有测试 |
| Backup 路径/篡改 | backup_id 严格校验防路径穿越；manifest BLAKE3 含自身 checksum；恢复 staging/逐文件校验；displaced 保留不删除；不同 Space/Version 拒绝 | `r5_backup` 10 tests；`mindspace_r51_maintenance` |
| Restore 越权/复活 | 预检要求 `replace_existing` 才能覆盖非空目标；Forget 复活风险默认阻断，显式覆盖并 warning；目标 state 属于不同 Space 拒绝；Runtime 额外拒绝 active lease 恢复 | `r5_backup`、maintenance test |
| Cutover 配置篡改 | 复用 `provider_config::update_at` 原子写 + 校验解析；保留注释/未知表；journal 不含正文/密钥；preflight 阻断 pending/active 状态；无数据删除/迁移 | cutover 单测 + maintenance test + 真实 Desktop |
| Usage 隐私 | 只读聚合 `model_requests` 用量字段（kind/provider/model/tokens/cost/latency），不读取/输出 prompt/response 正文；无 pricing 显示未知不为 0 | `summarize_usage` 单测；CLI usage 真实日志 |
| 密钥/凭据 | 所有真实验收通过 `api_key_env` 解析 `DEEPSEEK_API_KEY`，不打印/不写入仓库/日志；UI/日志仅显示 provider/model 与用量 | 搜索证据无 `sk-`/真实 key；provider 配置仅 env 名 |
| 报告/截图隐私 | 隔离临时 HOME/workspace；截图仅含临时路径、生成代号与知识样本；无真实用户 Vault/记忆 | `evidence/` 人工检查 + grep 扫描 |

## 覆盖维度与测试

1. **Space 权限隔离**：共享 state 的 Space 读取/查询/关系/资产/Forget 隔离；未授权/未知 Space 失败关闭（`search_and_index::spaces_are_query_and_relation_isolated_in_shared_state`、`r5_quality::forget_is_space_scoped_and_never_resurrects_in_shared_state`、app `mindspace_integration::r3_space_queries_reject_unknown_and_read_denied_spaces`、`r4_assets`）。
2. **Proposal / Commit 安全**：approval 与 apply 分离、CAS 冲突不覆盖用户字节、非法转移拒绝、拒绝后抑制相同证据、secret 内容在写入前拒绝、并发审批单决定、瞬态写失败保持已批准可重试、stale model proposal 冲突保留人类编辑（`proposal_commit` 9 tests、`r5_quality`、`mindspace_integration`）。
3. **Prompt Injection / 不可信数据边界**：观测、节点正文、标题、wikilink、检索结果均以不可信数据包装；模型输出必须经工具 schema + 宿主 gate（证据/身份/语言/演化/治理）；deterministic corpus gate 覆盖伪造证据/secret/forgotten/重复关系/冲突不覆盖等负例（`deterministic_corpus_gate_evaluation`、`mindspace_integration::recalled_memory_is_framed_as_untrusted_data...`、`r41_visual`）。
4. **Forget / Restore / 抑制**：tombstone 持久化先于 unlink，崩溃恢复；forget 清理 revisions/blobs/index 并阻止重建；restore 默认阻止复活；shared blob 仍被引用时保留；pending tombstone 文件变更 quarantine 不删除（`forget_safety` 6 tests、`r5_backup`）。
5. **路径 / 符号链接 / 文件名**：note/organizer 路径遍历与重复路径拒绝；symlink/越界文件拒绝或忽略；Unicode/特殊字符往返；未知 frontmatter/CRLF 保留（`vault_consistency`、`r3_direct_and_attention::user_note_gates_reject...`、`path_escape_and_symlink_files_are_rejected_or_ignored`）。
6. **视觉/OCR/Markdown 不可信内容**：视觉输出严格 schema/负面 JSON/无文本 vs invalid 区分；未 consent 不发送；unknown remote 不自动重放；资产路径/来源归属/forget 检查（`r41_visual`、`r4_assets`、真实 R4.1 Desktop 人工确认/修正与模型结果分离）。
7. **Legacy/MindSpace 路由安全**：单后端互斥、无双写/回填、失败关闭不回退 Legacy（`mindspace_switch`、`mindspace_fail_closed`、`mindspace_disabled`）。
8. **桌面/终端边界**：未改权限模型、sandbox 或 FullAccess 语义；TUI 仅忽略新事件；未引入全局 config 修改（本机真实 HOME 未动）。

## 未验证/局限

- 真实恶意注入样本（在恶意 Markdown/OCR 中嵌入攻击指令并观察真实 Provider 行为）未做专项真实对抗测试；现有为确定性/受控 prompt/gate 测试与真实正常内容验收。
- Windows/Linux 权限/隔离未测；云/多租户威胁模型属 R6。
- 备份未加密（本地静态明文），属既有边界并在 `remaining-gaps.md` 列出。
- 报告脱敏扫描覆盖自动证据目录；人工截图可能包含临时路径（非敏感）。
