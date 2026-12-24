# Graph Performance (Exact 10k)

## 结论

使用仓库既有 R5 scale benchmark 生成**精确 10,000 节点**数据集，再在真实 Electron + 共享 Bridge + 真实 debug Runtime + 隔离 HOME/profile 上执行图谱验收。最终 main 的 10k 验收 **13/13 PASS**：typed projection 有界返回 240 节点 / 239 边，UI 渲染 240 节点 / 238 边并显示降级说明，交互最大事件循环延迟 44ms，DOM 有界，无 renderer error。数据未被 UI 修改。

## 数据集与生成

- 夹具：`R5_SCALE_NODES=10000` 运行 `leveler-mindspace --test r5_scale -- --ignored`；种子 `r5-scale-seed-20261223-v1`；空间 `sp_01makmxgh8ydvaby5efcc6eb53`。
- 规模报告（`evidence/main-validation/graph10k/scale/scale-10000.json`）：state nodes **10000**、relations 9998、revisions **10501**、sources 1221、vault_files 10011；initial reconcile 165,804ms；index rebuild 2,565ms；100 incremental edits reconcile 5,368ms；unchanged reconcile 1,670ms。
- 准备数据集与 Electron 运行分开测量，UI 测试测的是 typed protocol 查询 + 投影 + 渲染交互，不把 initial reconcile 混入 UI 性能数字。

## 最终 main 结果（`evidence/main-validation/graph10k/graph-10k-evidence.json`）

| 指标 | 结果 |
| --- | --- |
| typed graph query 样本 | 170.3 / 135 / 162 ms |
| projection meta | `node_limit=240`, `edge_limit=480`, `nodes=240`, `edges=239`, `total_nodes=10000`, `total_edges=239`, `truncated=true` |
| UI 首次渲染 | 256 ms（launch-to-first-assistant-reply 1991ms；open MindSpace 225ms） |
| UI nodes / edges | 240 / 238；`.ms-graph-degrade` 显示“大图简化显示：已隐藏部分标签与阴影以保证交互流畅” |
| 统计文案 | `显示 240 / 共 10000 个节点 · 238 / 共 239 条边 · 大图已简化` |
| 渲染最大事件循环延迟 | **44 ms**（5 ticks） |
| 筛选 wikilink / all | 54ms / 54ms；结果 0 边 / 238 边 |
| 搜索 | 9 ms；match=1 dim=239 |
| 选中 / 跳转 / 局部 | 9ms / 104ms / 38ms；局部 1 节点 0 边 |
| DOM 总量 | 全局 2105；局部 430；多次全局/局部切换稳定为 2105/430/2105/430…（无累积） |
| 桌面响应 | 2 ms，无错误 |
| 数据集完整性 | UI 操作后仍 10,000 节点、10,501 revisions、10,011 vault files；`index_status=ready` |
| Renderer 错误 | `[]` |
| 内存参考 | JS heap used 12,733,462 bytes；Graph Tab 进程内存 after graph 358,272KB（before 168,864KB，macOS `ps` 口径）；仅参考非硬预算 |

实施分支 `evidence/graph10k/graph-10k-evidence.json` 同口径 PASS；截图 `graph-10k-light-1280.png` 保留于两处证据目录。

## 实现预算与降级

- Runtime typed query 设 240 节点 / 480 边上限，返回 `total_nodes`、`total_edges`、`truncated`，UI 明确展示截断。
- >160 节点或 reduced motion 时同步安定布局、隐藏部分标签/阴影（`.ms-graph-degrade`），不做持续 rAF 重排；图谱不随轮询销毁重建。
- 搜索/筛选在已加载有界投影上操作，DOM 全局/局部切换不增长。
- 选型为 SVG 有界 DOM，未引入 WebGL/Worker；当前实测满足预算。

## 限制

- 10k 性能验证是**有界投影下的真实数据集交互**，不是 10,000 节点全量同屏布局；未宣称全量同屏渲染。
- 测试机为当前 macOS aarch64 本机；未测 Windows/Linux 或低端 GPU。
