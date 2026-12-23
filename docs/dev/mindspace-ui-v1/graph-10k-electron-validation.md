# Final 1 · 精确 10,000 节点 Electron 图谱验收

## 结论

`GRAPH_10K_ELECTRON = PASS`、`GRAPH_INTERACTION = PASS`、`GRAPH_SOURCE_CORRECTNESS = PASS`。

在真实独立数据集中完成：R5 Scale Benchmark 预生成 10,000 节点、持久化与索引验证完成后，再启动真实 Runtime + Electron + 共享 Bridge，通过真实 Typed Protocol 查询并操作 MindSpace 图谱窗口。13/13 检查通过，0 renderer error，无冻结。

## 数据集（阶段一：离线预准备）

由 `capabilities/leveler-mindspace/tests/r5_scale.rs`（Release profile，固定 seed `r5-scale-seed-20261223-v1`，`R5_SCALE_ROOT` 保留数据集）生成并验证：

| 项 | 值 |
| --- | --- |
| Space | `sp_01mahqc1ts2s32wcj3cbjqgzw1`（R5 Scale） |
| 真实 Node 数 | 10,000（CLI status `node_count=10000`） |
| State relations | 9,998（seed 9,999；commit 更新后权威计数 9,998） |
| Sources | 1,221（`count_sources`：1,000 seeded + 200 observation sources + 21 evidence/issue） |
| Revisions | 10,501 |
| 其他 seed | assets 10、extracted_chunks 10、visual_ocr_chunks 20、observations 200、proposals 20（1 decide+commit → 19 pending）、attention_issues 20、tombstones 10 |
| Vault 文件 | 10,011（10,000 节点 + 10 资产 + Home 引导） |
| Index 状态 | `ready`；rebuild 后 `indexed_nodes=10000` |
| Index 身份 | `index.sqlite` SHA-256 `094f8429ef3547e3f1ef840fcbbfcd30dd5b0e39da9ee5725eca35672fc49be2` |
| 基准耗时（Release，仅准备阶段） | initial_reconcile 217,063 ms；incremental 5646 ms；index_rebuild 927 ms；unchanged reconcile 526 ms |

> 准备阶段的 217.063 s Reconcile 属于后端规模基线，不计入 Electron 图谱查询/渲染耗时；本轮未优化该既有瓶颈。

## 真实 Electron + Typed Protocol 测量（阶段二）

环境：macOS arm64、真实 Electron 44.5.1（源码启动）、共享 Bridge、debug Runtime（来自最终候选干净构建，身份见 `evidence/final-integration/electron-suite-summary.log`）、隔离测试 HOME/profile/workspace，配置指向预准备 Vault/state。

| 指标 | 实测 |
| --- | --- |
| 启动到首个助手回复（含 fixture 会话） | 1,122 ms |
| 打开独立 MindSpace 窗口 | 198 ms |
| Typed Protocol `query_mind_space_graph(240, 480)`（3 次） | 122.4 / 115.4 / 116.6 ms |
| 图谱首次渲染（点击 Rail → 有界节点渲染完成） | 229 ms |
| 过滤（语义→双链 / 恢复全部） | 26 ms / 31 ms |
| 图谱搜索（输入过滤节点） | 10 ms |
| 顶点选择 → Inspector | 4 ms |
| 节点跳转打开笔记 | 73 ms |
| 局部图谱 | 49 ms |
| 渲染进程最大事件循环滞后（50ms 探针，图谱打开期间） | 68.1 ms（无冻结） |
| 图谱后 Desktop 响应（renderer + chat evaluate） | 1 ms |
| Renderer JS Heap（图谱交互后） | used 11.70 MB / total 30.15 MB / limit 4,395.63 MB |
| Electron 进程内存 RSS（图谱前 → 后） | Browser 214,496 → 223,744 KB；GPU 102,272 → 147,088 KB；MindSpace Tab 169,168 → 286,816 KB；聊天 Tab 164,320 → 170,688 KB |
| CPU（图谱交互后瞬时采样） | MindSpace renderer 2.73%，Browser 0.79%，GPU 0.78% |
| Electron Page Error | 0 |

## 有界投影与交互检查

| 检查 | 结果 | 细节 |
| --- | --- | --- |
| 精确 10k 数据集 + Index Ready | PASS | CLI status `initialized=true`、`index_status=ready`、`node_count=10000`；state counts 与 report 一致 |
| Typed Protocol 有界查询 | PASS | `node_limit=240`、`edge_limit=480`、`nodes=240`、`edges=239`、`total_nodes=10000`、`total_edges=239`、`truncated=true`；同时满足协议 max clamp（240≤300，480≤600） |
| 节点/边来源正确 | PASS | 240/240 节点路径存在于 Vault；抽查 24 个文件 H1 标题匹配；239 条边均为 `relation` 且关系类型 `related_to`、含 `relation_id`；端点均在投影节点内或 dangling 合法；该 seed 的双链语法未解析出 wikilink 边（0 条，如实记录） |
| UI 有界与降级 | PASS | DOM `.ms-gnode=240`、`.ms-gedge=238`（投影 239 中 1 条 dangling 不绘制，统计显示 238/共 239）、`.ms-graph-degrade=true`、统计「显示 240 / 共 10000 个节点 · 238 / 共 239 条边 · 大图已简化」 |
| 过滤 | PASS | `wikilink` 过滤 → 240 节点 / 0 边；恢复 `all` → 240 / 238，统计变化且 DOM 有界 |
| 搜索 | PASS | 输入「知识节点 0」→ match 1 / dim 239 |
| 节点选择 → Inspector | PASS | 选中「知识节点 0」，Inspector 显示节点类型/状态/信任/路径/打开节点/局部图谱 |
| 节点跳转 | PASS | Enter 打开笔记「知识节点 0」标签 |
| 局部图谱 | PASS | 「局部图谱 · 2 个节点 · 1 条边」，节点/边均在界内 |
| DOM 无界增长检查 | PASS | 全局/局部切换 3 轮：全局 DOM 1,999 稳定、局部 335 稳定（无累积增长） |
| Desktop 不无响应 | PASS | 响应 1 ms，Page Error 0 |
| UI 只读不改数据集 | PASS | 交互后 index 仍 ready、节点数仍 10,000、Vault 文件仍 10,011 |

## 复跑方法

```sh
# 阶段一（约 4 分钟 Release）
CARGO_PROFILE_RELEASE_STRIP=false R5_SCALE_NODES=10000 \
R5_SCALE_ROOT=/tmp/leveler-ui-v1-10k-fixture/home/mindspace \
R5_SCALE_OUT=/tmp/leveler-ui-v1-10k-fixture/scale-10000.json \
cargo test --release --offline --locked -p leveler-mindspace --test r5_scale r5_scale_benchmark -- --ignored --nocapture

# 阶段二（真实 Electron）
LEVELER_GRAPH10K_FIXTURE=/tmp/leveler-ui-v1-10k-fixture/home/mindspace \
LEVELER_GRAPH10K_REPORT=/tmp/leveler-ui-v1-10k-fixture/scale-10000.json \
LEVELER_BINARY=<abs>/target/debug/leveler \
node products/codeleveler/desktop/scripts/mindspace-graph-10k.mjs
```

证据：`evidence/final-integration/graph10k/graph-10k-evidence.json`、`graph-10k-light-1280.png`、`evidence/final-integration/graph10k.log`。

## 未覆盖

- 真实外部 Provider 与真实用户 Vault 不参与图谱验收（只读预生成受控数据集）。
- 未做 100k 节点或长时间内存泄漏 soak；未修改生产默认容量/权限来取得 PASS。