# 真实 Electron 验收

## 环境与隔离

- 入口：`products/codeleveler/desktop/scripts/mindspace-ui-v1-1.mjs`（`LEVELER_BINARY=<runtime>`，可用 `LEVELER_UI_V11_OUTPUT` 指定证据目录）。
- 真实 Electron 44.5.1（source run，`desktop-launch.mjs`）+ 真实 debug Runtime + 唯一共享 Bridge + 隔离临时 `LEVELER_HOME`（`~/.leveler-ui-v11-*`）、临时工作区（`/tmp`/realpath）、独立 Chromium profile；结束后清理。
- 测试 Provider：仅本地 `127.0.0.1` HTTP SSE fixture，不访问外网；真实数据由真实 Vault/State/SQLite、真实 reconcile/graph、真实 PDF 导入与 Timeline 驱动。
- 数据夹具：两个 Space（主 Space `UI V1.1 Acceptance Space` + 同 state 的 `UI V1.1 Other Space` 含同名 `Memory Engine`）；主 Space 含丰富 Frontmatter 笔记（注释/引号/数组/多行/非 ASCII/自定义字段）、正式关系（supports/depends_on）、dangling 关系、未解析 Wikilink、CRLF 笔记、非法 YAML 笔记、纯 Markdown 笔记、重启草稿笔记；导入真实 `manual-zh.pdf` 生成 50/300/1000 行长 Diff 及新增关系/更新笔记提案。

## 最终 main 复验

在最终 main 干净源码（`c50c754c`）重新构建并运行同一脚本：`evidence/final-main/real-electron/acceptance.json`，68 checks / 0 failed / 0 renderer errors / 17 screenshots，二进制 `1.0.30 (c50c754c43e5)`。

## V1.1 结果

**PASS：68 checks，0 failed，0 renderer errors；17 张截图。** 原始结果：`evidence/real-electron/acceptance.json`、运行日志 `run.log`。

检查分组：

| 分组 | 覆盖检查 |
| --- | --- |
| 窗口/多 Space 夹具 | `fixture_reconciled_with_expected_parse_error`、`independent_native_mindspace_window`、`multi_space_picker_available` |
| Inspector | `inspector_entity_dedup`、`inspector_relation_semantics_preserved`、`inspector_backlink_preserved`、`inspector_relation_sources_preserved`、`inspector_unavailable_targets_not_openable`、`inspector_responsive_960`、`inspector_related_opens_note`、`inspector_selected_related_highlight`、`inspector_relation_source_jump`、`inspector_graph_relation_semantics_consistent` |
| Frontmatter | `reading_view_hides_managed_frontmatter`、`frontmatter_default_body_view`、`frontmatter_responsive_960`、`frontmatter_expand_shows_raw_yaml`、`frontmatter_source_mode_shows_full_markdown`、`frontmatter_folded_cursor_guard`、`frontmatter_lossless_body_save`、`frontmatter_revision_cas_updated`、`frontmatter_manual_source_edit_saved`、`frontmatter_crlf_folded`、`frontmatter_crlf_bytes_preserved`、`frontmatter_invalid_retains_full_source_and_warns`、`frontmatter_no_frontmatter_draft_state` |
| 外部编辑/Obsidian 兼容 | `external_frontmatter_refreshed_in_editor`、`external_frontmatter_preserved_on_body_save`、`cas_conflict_preserves_external_frontmatter`、`cas_conflict_reload_keeps_clean_view` |
| 审核长 Diff/状态 | `review_long_proposals_created`、`review_sticky_actions_50_top`、`review_pending_actions_correct`、`review_deferred_actions_correct`、`review_resume_returns_pending`、`review_approved_actions_correct`、`review_applied_actions_no_repeat`、`review_approved_commit_applied_via_authority`、`review_sticky_actions_applied`、`review_long_diff_truncation_explicit`、`review_long_diff_full_candidate_readable`、`review_sticky_actions_1000`、`review_rejected_actions_correct`、`review_long_diff_complete_scrollable`、`review_sticky_actions_300_top`、`review_diff_scrolls_to_bottom_without_overlap`、`review_actions_do_not_move_on_scroll`、`review_poll_preserves_scroll_position`、`review_keyboard_reaches_all_actions`、`review_sticky_actions_1280_light/dark`、`review_sticky_actions_1600_light/dark`、`review_sticky_actions_960_dark`、`review_responsive_960_no_overflow`、`review_sticky_actions_update`、`review_commit_conflict_reported`、`review_conflict_does_not_overwrite_vault`、`review_sticky_actions_conflict`、`review_conflict_keep_manual`、`review_relation_proposal_applied` |
| 草稿重启 | `draft_restart_restores_frontmatter_folding`、`draft_restart_save_preserves_frontmatter` |
| Space 隔离 | `space_isolation_switches_vault`、`space_isolation_no_cross_space_merge`、`space_isolation_main_space_intact` |
| 双窗口/稳定性 | `chat_window_preserved_alongside_mindspace`、`no_renderer_errors` |

## 响应式与主题矩阵

- 长 Diff 审核：1600×1000、1280×800、960×600 × 浅色/深色均执行操作栏可见性与越界检查；960 额外断言 footer/main 无横向滚动、按钮均在视口内；截图含 1600 浅色、1280 浅/深、960 浅/深。
- Inspector / Frontmatter：1280 浅/深、960（Inspector 为窄屏 overlay 抽屉，正文不被挤压；Frontmatter 摘要卡不越出工作区）+ 1600 布局断言。
- 既有 V1 响应式/视觉回归 15 项 PASS（40 截图）。

## 说明

- 本隔离 Provider 不访问真实模型服务；真实外部 Provider 未在本轮重跑（历史 R5 Final 证据保留）。
- 截图里出现的长 Diff 文案为测试夹具生成；所有业务写入仍由 Runtime 真实状态机执行。
