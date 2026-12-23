# Watcher 与 Index 性能

| 项目 | R5 证据 | 结果 |
| --- | --- | --- |
| Watcher 外部编辑去抖/自写忽略/循环防护 | `leveler-app/tests/mindspace_watcher.rs::watcher_reconciles_external_edits_debounces_and_ignores_self_writes` | PASS（3.12s） |
| Watcher 生命周期/重启 | app 测试子集（`mindspace_watcher`）；watcher status 为无内容统计；R4.1 既有 watcher 回归 | PASS |
| Index rebuild 规模 | `r5_scale`：1k 1.72s / 5k 9.21s / 10k 3.65s（debug 噪声，随 N 有界） | PASS |
| 搜索规模 latency | 10k：unique P95 2.61ms、shared P95 4.55ms、CJK P95 7.98ms；Recall P95 1.63ms | PASS |
| Graph 规模 | 10k depth2 P50 28ms / P95 105.8ms（20 样本） | PASS（可用但有提升空间） |
| 大规模 reconcile | 1k 37.4s / 5k 206.7s / 10k 503.2s（debug 全量扫描+索引）；100 external edits 1k 10.4s/5k 9.2s/10k 34.1s；unchanged 1k 1.1s/5k 6.8s/10k 6.0s | 有界线性为主；单事件触发全量扫描是既有设计，非 R5 新回归 |
| Watcher 事件风暴/100k 变更 | 未单独注入 | NOT_TESTED（明确缺口） |

**结论**：未发现单文件事件导致无限重扫的架构改动；R5 不重写 Watcher。大规模逻辑与索引重建满足本地可用；全量 reconcile 的 debug 耗时高，release/增量优化属于后续性能专项，不在 R5 未授权重写范围。
