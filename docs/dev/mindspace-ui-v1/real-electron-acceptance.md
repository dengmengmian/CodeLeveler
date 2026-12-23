# 真实 Electron 验收（最终）

## 环境与隔离

- 入口：
  - 核心验收 `products/codeleveler/desktop/scripts/mindspace-ui-v1.mjs`
  - UX/边缘/审核闭环 `products/codeleveler/desktop/scripts/mindspace-ux-closure.mjs`
- 真实 Electron 44.5.1 + 真实 debug Runtime（worktree `target/debug/leveler`, `1.0.30 (643b2c0aa554)`；运行 HEAD `ead6fd5e`）+ 主进程唯一共享 Bridge + 真实 Vault/State。
- 隔离：临时 `LEVELER_HOME`（`.leveler-ui-v1-*` / `.leveler-ux-closure-*`）、临时工作区（`os.tmpdir()/...-work-*`）、独立 Chromium profile；结束退出 app 并清理临时目录。
- Provider：仅本地 `127.0.0.1` HTTP 测试 SSE fixture（无外部网络；chat 文本 `CLOSURE_OK`/`FIXTURE_UI_V1_OK`、organizer tool_calls、vision 结果/故障注入），生产代码无 mock。
- 真实数据：真实 Vault 目录与 reconcile/index、真实 PDF/PNG/DOCX/TXT/corrupt PDF fixture，以及 closure 中生成的外部引用文本/提案资料。
- 结果文件：`evidence/real-electron/acceptance.json`（104 checks PASS，19 screenshots）、`evidence/final-electron/closure-evidence.json`（41 checks PASS，17 screenshots），均断言无 renderer `pageerror`。

## 核心验收结果

**PASS：104 checks，0 failed，0 renderer errors；19 张真实窗口截图。**

- 截图：`v1-workspace-home-light-1280`、`v1-note-light-1280`、`v1-editor-light-1280`、`v1-pdf-reader-light-1280`、`v1-pdf-comparison-light-1280`、`v1-ocr-consent-1280`、`v1-image-ocr-light-1280`、`v1-review-applied-light-1280`、`v1-committed-note-source-1280`、`v1-local-graph-light-1280`、`v1-maintenance-light-1280`、`v1-workspace-light/dark-{1600,1280,960}`、`v1-graph-light/dark-1280`。
- 响应式最终矩阵：1600×1000（3200×2000）、1280×800（2560×1600）、960×600（1920×1200）；`responsive_960_compact` 断言无页面横向滚动、Explorer≥200、content≥400；960 下 Inspector 不挤压正文。
- 核心新增 UX 断言：`workspace_shell_layout`（home 无 Inspector）、`workspace_three_column_layout`（note 三栏）、`explorer_navigation_duplicates_removed`、`note_toolbar_read_actions_simplified`、`source_compare_in_inspector`、`pdf_default_focus_without_comparison_panel`、`image_default_focus_without_comparison_panel`、`graph_chrome_simplified`、`graph_help_disclosure_accessible`、`review_list_simplified`。

### 任务书 25 步真实工作流映射

| 步骤 | 断言 |
| --- | --- |
| 1–3 打开 CodeLeveler/知识空间/独立窗口 | `real_chat_session_ready`、`independent_native_mindspace_window`、`chat_window_content_untouched` |
| 4 浏览目录 | `workspace_shell`、`canonical_and_custom_directories`、`explorer_search_note`、`navigation_directory_preserved` |
| 5–10 笔记/编辑/保存/修订/多标签/历史 | `markdown_read_view`、`wikilinks_rendered`、`codemirror6_editor_mounted`、`controlled_editor_save`、`revision_history_visible`、`revision_restore`、`history_back_to_previous_note`、`history_forward` |
| 11–14 PDF/页码/OCR/来源返回 | `real_pdf_canvas_rendered`、`pdf_default_focus_without_comparison_panel`、`pdf_original_extracted_comparison`、`pdf_zoom`、`pdf_page_jump_and_next`、`ocr_result_model_derived`、`source_deep_link_opens_pdf`、`source_compare_in_inspector` |
| 15–18 图谱/全局局部/筛选/节点跳转 | `graph_rail_highlighted`、`global_graph_real_nodes_and_edges`、`local_graph_mode`、`graph_relation_category_filter`、`graph_relation_type_filter`、`graph_node_selection_inspector`、`graph_node_opens_note`、`local_graph_source_edges`、`graph_source_node_opens_real_asset` |
| 19–21 AI 提案/提交/CAS 冲突 | `review_center_pending_proposals`、`review_diff_and_evidence`、`proposal_approved_and_committed`、`semantic_relation_committed`、`cas_conflict_reported_without_overwrite`、`conflict_keeps_local_draft`、`conflict_reload_server_version`、`conflict_adopt_latest_then_save` |
| 22 维护 | `maintenance_entry_tabs`、`r51_usage_reachable`、`r51_backup_and_verify_reachable`、`r51_health_settings_reachable` |
| 23–24 返回聊天/重开 MindSpace | `reopen_mindspace_restores_tabs_and_draft`、`reopened_draft_saved_through_authority`、`closing_chat_keeps_mindspace`、`mindspace_works_after_chat_closed`、`both_windows_visible_again` |
| 25 重启持久化 | `graceful_app_quit_exits`、`desktop_restart_restores_chat_session`、`restart_menu_opens_mindspace_directly`、`desktop_restart_restores_workspace`、`desktop_restart_restores_unsaved_draft`、`restored_draft_saves_after_restart`、`restored_frontmatter_remains_valid` |

### 架构修订 12 项窗口验证映射

| # | 验证项 | 断言 |
| --- | --- | --- |
| 1 | 打开 Chat | `real_chat_session_ready` |
| 2 | 启动独立 MindSpace 窗口 | `independent_native_mindspace_window` |
| 3 | 编辑笔记 | `codemirror6_editor_mounted`、`controlled_editor_save` |
| 4 | Chat 同时执行真实任务 | `chat_task_started_for_concurrency`、`chat_task_running_during_mindspace_edit`、`concurrent_chat_task_completed` |
| 5 | 两窗正常响应 | `concurrent_chat_task_completed`、`both_windows_visible_again`、`both_windows_usable_after_reconnect`、`no_renderer_errors` |
| 6 | 关闭 Chat，MindSpace 继续 | `closing_chat_keeps_mindspace`、`mindspace_works_after_chat_closed` |
| 7 | 重开 Chat 会话恢复 | `reopen_chat_restores_original_session`、`desktop_restart_restores_chat_session` |
| 8 | 关闭重开 MindSpace 标签/草稿正确 | `closing_mindspace_keeps_chat`、`reopen_mindspace_restores_tabs_and_draft`、`mindspace_window_bounds_restored`、`draft_preserved_across_tab_switch` |
| 9 | 重复打开不产生额外窗口/Runtime | `duplicate_open_focuses_existing_window`、`single_shared_runtime_bridge`、`reconnect_keeps_single_bridge` |
| 10 | 断线重连两窗收敛 | `runtime_disconnect_projected_to_both_windows`、`runtime_reconnect_converges_both_windows`、`both_windows_usable_after_reconnect` |
| 11 | 权限/Revision/CAS | `cas_conflict_*`、`revision_restore`、`proposal_approved_and_committed`、`semantic_relation_committed` |
| 12 | 退出与重启持久状态 | `quit_prompt_mentions_unsaved_drafts`、`cancelled_quit_keeps_both_windows`、`graceful_app_quit_exits`、`desktop_restart_*` |

## UX Closure 验收结果

**PASS：41 checks，0 failed，0 renderer errors；17 张 1280×800（2560×1600）截图。**

覆盖：Legacy/Disabled/未初始化/空 Vault/无权限 Space 回退；审核 Defer/Resume/Reject/冲突/保留人工/重新评估提交/Attention 关闭/Unknown 30s 超时与不自动重放；Runtime 断开/Bridge 重连；外部引用未授权→授权→权限撤销→文件缺失；OCR 失败/无 vision；Backup/Verify/Restore/Displaced/Cutover 回滚与重新启用；Forget；41 标签；305 节点有界图谱（240 节点 + 大图简化）。逐项见 `edge-state-validation.md`、`review-flow-validation.md`、`final-electron/closure-evidence.json`。

### 特殊测试状态（最终）

| 场景 | 状态 | 证据 |
| --- | --- | --- |
| 外部 Obsidian 修改/CAS | PASS | acceptance 外部写 + watcher reconcile + 冲突；未重跑真实 Obsidian.app |
| PDF 损坏/文件缺失/权限撤销 | PASS | `corrupt_pdf_error_state`、`edge_missing_external_original`、`edge_external_permission_revoked` |
| Runtime 断开/重连/Unknown | PASS | acceptance 断线重连两窗 + closure `runtime_disconnect_visible`/`bridge_reconnect_restored`/`review_unknown_timeout_state` |
| 未初始化/Legacy/Disabled | PASS | `edge_*` checks + 截图 |
| 无权限 Space | PASS | 真实第二 Space deny_owner 夹具 + 回退 banner |
| 空 Vault | PASS | `edge_empty_vault_*` |
| OCR 失败/无 vision | PASS | `edge_ocr_failure_state`、`edge_no_vision_model` |
| 大标签/大图有界 | PASS（305 节点） / 精确 10k 未测 | `large_tab_set_*`、`large_graph_bounded_and_degraded`；见 `edge-state-validation.md` |
| Dark/Light/键盘 | PASS | 6 主题截图 + `keyboard_*` |

## 未验证项

- 精确 10,000 节点真实 Electron 图谱夹具（305 节点同一有界路径已验证；`r5_scale_benchmark` ignored 未重跑）。
- 真实外部 Provider、真实 Obsidian.app、Windows/Linux。
- 旧 R3/R4/R4.1/R5.1 脚本自身未重写；场景迁移见 `legacy-e2e-migration.md`。
- Attention `重开/忽略/重新评估` 子动作、所有快捷键逐平台矩阵。
- main 工作区集成与最终 main 验证（`LOCAL_MAIN_INTEGRATION = BLOCKED`）。