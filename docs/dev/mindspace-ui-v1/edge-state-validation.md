# 关键交互与边缘状态验收（真实 Electron）

## 取证范围

- 运行 `products/codeleveler/desktop/scripts/mindspace-ux-closure.mjs`：真实 Electron 44.5.1 + 真实 debug Runtime（worktree binary，`1.0.30 (643b2c0aa554)`，Rust 源在最终集成分支未变化）+ 共享 Bridge + 隔离 HOME/Vault/workspace/profile + 本地测试 SSE Provider。
- 最终运行证据：`evidence/final-electron/closure-evidence.json`（`runtime_head` = 该次运行 HEAD；最终脚本与实现已提交于 `ead6fd5e`，Runtime 源与其祖先 `643b2c0a` 相同）。**41 checks PASS，0 failed，0 renderer errors，17 张 1280×800 真实窗口截图**。
- 不访问真实 Provider、不使用用户真实 Vault，不把静态 HTML 当作 Electron 结果。

## 边缘状态对照

| 状态 | 真实触发方式 | 自动化断言（check name） | 观察结果 | 截图 |
| --- | --- | --- | --- | --- |
| 未初始化 | 合法 `[mindspace]` 配置但 state 未初始化 | `edge_uninitialized_home` | 首页显示 `MindSpace 尚未初始化` 与备份/切换入口；不泄露内部路径/CLI 指令 | `edge-uninitialized-light-1280.png` |
| Legacy Memory | `enabled = false`, rollout active | `edge_legacy_explorer` / `edge_legacy_home` / `edge_legacy_maintenance_tabs` | Explorer 与首页显示 `当前使用 Legacy Memory`；维护仅 `Token 与成本`、`备份与切换` 两 tab | `edge-legacy-light-1280.png`、`edge-legacy-maintenance-light-1280.png` |
| Disabled | `enabled = false`, rollout off | `edge_disabled_home` / `edge_disabled_explorer` | 显示 `知识空间已禁用`，保留维护入口，无崩溃 | — |
| 无权限 Space | 同 state 初始化第二个 Space，fixture 内将其 policy `default_effect` 改为 `deny_owner`（仅测试夹具 SQLite） | `edge_unauthorized_space_falls_back_safely` | 请求被 Runtime 拒绝；UI 显示 `所选知识空间不存在或无权访问，已切换到当前可用知识空间。` 并回退到当前可用 Space，无 TypeError/白屏 | `edge-unauthorized-space-light-1280.png` |
| 空 Vault | 删除 bootstrap Home 并 reconcile 0 节点 | `edge_empty_vault_home` / `edge_empty_vault_explorer` / `edge_empty_new_note_dialog` | 首页显示 `暂无笔记` 单一 `新建笔记`；Explorer 仅空态；新建笔记模态可打开/取消 | `edge-empty-vault-light-1280.png` |
| 文件缺失 | 外部引用已授权提取后删除原文件，再 `重新解析` | `edge_missing_external_original` | 原件不可用/解析失败态返回，不冒充有效原件；已保存提取内容仍标明来源 | `edge-external-missing-light-1280.png` |
| 资产权限撤销 | 外部引用授权后 `chmod 000` 原文件，再 `重新解析` | `edge_external_permission_revoked` | Runtime 返回 `failed` + `Permission denied (os error 13)`；UI 标记 `原件不可用 · external_missing` 并显示原件当前不可验证；旧提取文本仍可见但明确不是有效原件 | `edge-external-permission-revoked-light-1280.png` |
| 外部引用未授权 | `assets import --reference-only`，未调用授权提取 | `edge_external_unauthorized` / `edge_external_authorized_extract` | 默认不读取外部文件；通过更多菜单 `授权提取内容` 后才读取并展示；不恢复正文按钮 | `edge-external-unauthorized-light-1280.png` |
| OCR 失败 | 测试 Provider 对 vision 请求持续返回 500 | `edge_ocr_failure_state` | 视觉结果卡片 `失败/model_derived`，带错误码与重试；不伪装成功；失败测试结束即清除故障注入 | `edge-ocr-failure-light-1280.png` |
| 模型无视觉 | 配置 `vision = false`，导入图片 | `edge_no_vision_model` | OCR 面板显示 `暂不可用` 与运行时原因；`ms-ocr-actions` 无按钮，不静默换模型 | `edge-no-vision-light-1280.png` |
| Runtime 断开 / Bridge 重连 | 审核操作超时后 SIGKILL 冻结的共享 Bridge | `runtime_disconnect_visible` / `bridge_reconnect_restored`（旧 PID→新 PID，仍只有 1 个 desktop-bridge） | 两个窗口均显示 `Runtime 未连接` + 断线 banner + `重新连接` 按钮；自动重连后恢复为 `Runtime 已连接`，无自动重放 | `review-unknown-timeout-light-1280.png`（重连后仍保留结果未知提示与待确认状态） |
| 大标签集 | 保存 41 个标签快照（含 40 篇真实节点）并在 1280×800 打开 | `large_tab_set_renders_without_page_overflow` / `large_tab_set_switch_works` | 41 tabs 全部加载，tab strip 横向滚动，document scrollWidth==innerWidth，切换标签正常 | `edge-large-tabs-light-1280.png` |
| 大图谱有界 | 305 节点 Vault；前端限 240 节点 / 480 边并触发 >160 简化 | `large_fixture_nodes` / `large_graph_bounded_and_degraded` | 实际渲染 240 节点；统计 `显示 240 / 共 305 个节点 · 大图已简化`，降级提示可见 | `edge-large-graph-light-1280.png` |

## 万级图谱说明（未声称已验证的部分）

- 当前真实 Electron 夹具验证了 305 节点下进入同一有界路径（`GRAPH_NODE_LIMIT=240`、`GRAPH_EDGE_LIMIT=480`、>160 简化降级）。**未在真实 Electron 中完成 10,000 节点夹具**：在隔离夹具中写入 10,000 文件后 CLI reconcile 在 60s 测试超时内未完成（更高 timeout 实验仍超过 3 分钟，已终止并清理临时目录）；未修改产品/Rust 代码去绕过。
- 仓库已有 `capabilities/leveler-mindspace/tests/r5_scale.rs`（`#[ignore]` 的 1k/5k/10k scale benchmark），本轮未重新运行；`leveler-mindspace` 全量测试 137 PASS / 1 ignored（即该 benchmark）。
- 因此 `LARGE_GRAPH_AND_TABS` 的大标签与有界路径为 PASS，**精确 10k Electron 状态保留为未验证**，矩阵中不把它写成已完成。

## 其他已知限制

- 真实外部 Provider（文本/vision）与真实 Obsidian.app 双向同步未在本轮重复运行；沿用 R5 Final 既有证据，本轮仅验证隔离测试 SSE Provider 下的真实 Electron/Runtime 行为。
- 未在 Windows/Linux 运行；macOS 实测。无权限 Space 夹具依赖测试用 SQLite policy 修改（不触及产品 schema）；资产权限撤销使用 macOS chmod 语义。
- 断线状态检测依赖 500ms 重连退避窗口；本轮真实运行稳定捕获 `Runtime 未连接` + banner + `重新连接`，未把一次偶发截图当作唯一证据。