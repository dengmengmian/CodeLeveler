# UI V1 功能验收矩阵

> 任务书 Section 13 的最终 Gate 列表、集成状态与判定原因见 [final-closeout-matrix.md](final-closeout-matrix.md)。本表补充原始功能覆盖证据索引（最终更新：UX Refinement & Final Closure，证据 commit `ead6fd5e`）。

| 功能 Gate | 状态 | 最终证据 |
| --- | --- | --- |
| R51_INHERITANCE | PASS | R5 Final main `a27acb62`/`ba50abb2` 已合并到分支；`mindspace_r51_maintenance` PASS；closure Legacy/Tabs、Backup/Verify/Restore/Cutover 闭环 |
| DESIGN_REFERENCE_V02 | PASS（缺 pdf-reader.png） | `docs/design/mindspace-ui-v1/SHA256SUMS`、`visual-comparison.md`、`visual-before-after.md` |
| BRANCH_ISOLATION | PASS | 仅 `mindspace-ui-v1` worktree；main 11 个并行脏文件未触碰 |
| WORKSPACE_SHELL | PASS | acceptance `workspace_shell` / `workspace_shell_layout` / `workspace_three_column_layout` |
| GRAPH_RAIL_POSITION | PASS | `graph_rail_position` / `graph_rail_highlighted` |
| REDUNDANT_ACTIONS_REMOVED | PASS | `redundant_actions_removed` + `redundant-controls.md` |
| FILE_TREE | PASS | `canonical_and_custom_directories` / `explorer_navigation_duplicates_removed` / `explorer_search_note` |
| SPACE_NAVIGATION | PASS | Space 状态/选择与 closure 无权限 Space 回退 |
| MULTI_TAB_WORKSPACE | PASS | acceptance 多标签/历史/关闭保护；closure 41 tabs 1280×800 |
| CODEMIRROR6_ADAPTER | PASS | `codemirror6_editor_mounted`；vendor + adapter |
| MARKDOWN_EDITING | PASS | `controlled_editor_save` / dirty / draft / 并发 Chat；`v1-editor-light-1280` |
| REVISION_AND_CAS | PASS | `revision_*`、`cas_conflict_*`、`conflict_*`、重启恢复保存/frontmatter |
| WIKILINK_NAVIGATION | PASS | `wikilinks_rendered` / `wikilink_navigation_opens_tab` |
| REAL_PDF_READER | PASS | `real_pdf_canvas_rendered` / zoom / page jump / corrupt error |
| IMAGE_READER | PASS | `image_reader_original_preview` / zoom / OCR consent / model_derived |
| DOCX_TXT_READER | PASS | `docx_extracted_content_view` / `txt_line_numbers` / `txt_search_highlight` |
| OCR_COMPARISON | PASS | PDF/image 默认无对照面板 + 按需 `对照`；closure OCR failure/no-vision/permission revoked |
| SOURCE_DEEP_LINK | PASS | `source_deep_link_opens_pdf` / `graph_source_node_opens_real_asset` / `source_compare_in_inspector` |
| GLOBAL_GRAPH | PASS | `global_graph_real_nodes_and_edges` / filters / zoom / pan |
| LOCAL_GRAPH | PASS | `local_graph_mode` / `inspector_local_graph_entry` / `local_graph_source_edges` |
| GRAPH_INTERACTION | PASS | select / double-click / zoom / pan / search / filters；`graph_help_disclosure_accessible` |
| GRAPH_SOURCE_CORRECTNESS | PASS | Node/Relation/Wikilink/Source 真实数据与 store 单测 |
| REVIEW_CENTER | PASS | acceptance approve/commit/relation/source；closure defer/resume/reject/conflict/reassess/attention close/unknown timeout，见 `review-flow-validation.md` |
| CONTEXT_INSPECTOR | PASS | 关联/来源/历史、AI 建议非阻塞；home/reviews/maintenance 不显示；`keyboard_escape_toggles_inspector` |
| R51_MAINTENANCE_UI_PRESERVED | PASS | 三分类可达；closure 真实创建/校验/恢复/Ui displaced/回滚/重启用；恢复显式确认与 displaced 保留 |
| GRAPHITE_THEME | PASS | 1600×1000/1280×800/960×600 × light/dark 实机截图 |
| RESPONSIVE_LAYOUT | PASS | `responsive_960_compact`；最终矩阵尺寸已按契约固定并等待真实 innerWidth/innerHeight |
| KEYBOARD_INTERACTION | PASS（已测子集） | `keyboard_cmd_k_search` / `keyboard_escape_toggles_inspector`；原生 summary/button 菜单键盘可操作；未全快捷键矩阵 |
| REAL_ELECTRON_ACCEPTANCE | PASS | 104 checks / 19 screenshots + closure 41 checks / 17 screenshots（真实 Electron+Runtime） |
| REAL_RUNTIME_INTEGRATION | PASS | 真实 debug Runtime/Vault/State + 单 Bridge；Provider 为隔离测试 SSE fixture |
| DESKTOP_REGRESSION | PASS | build/lint/typecheck/test（436） |
| CODING_AGENT_REGRESSION | PASS | `leveler-agent --lib` 788 PASS；acceptance Chat 并发/重连/重启 |
| ARCHITECTURE_GATE | PASS | `./dev arch` 50 packages/64 rules/ratchet 0 |

**OVERALL_UI_V1 = PARTIAL**（原因：精确 10k Electron 夹具未验证 + main 工作区并行脏文件导致 `LOCAL_MAIN_INTEGRATION = BLOCKED`；详见 `final-closeout-matrix.md`）。