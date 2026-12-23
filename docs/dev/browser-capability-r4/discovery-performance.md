# 发现性能与优化（最终候选）

环境：macOS 27.2.1 arm64，最终候选 `1.0.30 (f564963bb263)` SHA-256 `82c71f…`；同一机器/配置；隔离 home/repo；无浏览器进程启动。数据：`evidence/perf/performance.json`、`evidence/perf/discovery-breakdown.log`。

## 1. 优化前后对比（同口径）

| 测量 | R3 基线 | R4 修复后 | 变化 |
| --- | --- | --- | --- |
| CLI `browser list --json`（进程端到端） | 中位 **174.87 ms**（5 样本，170.67–190.53；R3 release） | 中位 **97.26 ms**（25 样本，95.67–107.16；p95 102.82） | **−44.4%**（约 −77.6 ms） |
| CLI cold 首跑 | — | **100.04 ms**（含进程启动） | 冷/热差仅 ~2.8ms（外加 in-process 冷启动见下） |
| CLI `browser rescan --json` | 未单独统计 | 中位 **97.24 ms**（25 样本，95.10–108.78；p95 102.73） | 显式重扫单次 |
| 进程内 `discover_all` 20 样本 | R3-B0 probe ~79.10ms | 中位 **75.67 ms**（20 样本，74.16–79.76；p95 78.85） | 主要为 OS 身份/签名成本 |
| `--version` 10 样本 | R3 8.60ms | 中位 **8.51 ms**（7.59–9.84） | 基线稳定 |
| 发现时额外浏览器进程 | 0 | **0**（before/after 0） | 只读 OS 元数据 |

## 2. 20 样本分项（`r4_discovery_breakdown`，release）

| 分项 | n | median / p95 / 范围 | 说明 |
| --- | --- | --- | --- |
| `DiscoveryInput::system`（OS 元数据输入：LaunchServices 查询 + plist + framework hint + 应用检查） | 20 | **76.24 ms** / 89.08 / 73.86–90.84 | 占绝对主项 |
| 纯分类/去重/排序 `discover_from_input` | 20 | **0.49 ms** / 0.55 / 0.44–0.55 | 可忽略 |
| `discover_all`（公共路径合计） | 20 | **75.67 ms** / 78.85 / 74.16–79.76 | 与 OS 输入一致（同进程 OS 缓存） |
| 冷启动首轮（首调用） | 1 | system **103.00 ms**；首轮 classify/identity 初始化 **527.33 ms** | 动态框架/代码签名首次懒加载冷成本；热稳定 ~76ms |
| 应用元数据/签名分项（`inspect_application_path`，各一次） | 5 apps | Safari **29.26 ms**；Firefox **31.57 ms**；ego lite **11.75 ms**；CFT /Applications **0.46 ms**；CFT dogfood **0.41 ms** | Safari/Firefox/ego 的代码签名/身份校验占 ~72.6ms；CFT ad-hoc 极快 |

归因：旧 174.87ms 中的冗余来自 **配置未变仍调用 discovery**（task/turn/设置刷新）、CLI list/rescan **双重扫描**、Desktop 刷新/轮询重复扫描。修复后仅保留一次显式刷新；剩余 ~76ms 是必要的 OS 查询 + 身份/签名校验（不能跳过、不能按文件名/永久缓存替代）。CLI 端到端 97ms 中 ~76ms 在进程内发现，~17ms 为进程启动/CLI 初始化/输出。

## 3. 其他入口

- Desktop 设置打开：最终候选 `settings_open_ms` **161 ms**（`desktop-settings-perf.json`；从快捷键到 Agent & skills 区域出现，含 UI 渲染；另一次 181ms），状态刷新/轮询不再因同配置触发额外扫描（`refresh_probe_configuration` 仅配置变化才重扫，显式 rescan 承担刷新）。
- Agent 首次加载/首个浏览器：无 Browser Agent 3 样本中位 **2,075.78 ms**（1.91–4.41s 网络波动），0 tool、0 browser launch；首个浏览器真实 Provider 任务（GLM）T09 自然激活 10.125s / 6 tools / 1 launch，T01 30.6s / 17 tools / 1 launch；周期 270.85ms 平均（Soak，含真实浏览器操作）。首个浏览器启动成本来自 Chrome 进程拉起/握手（资源场景 1 实例 ready ~649ms 含 CFT 启动/验证）。
- 多 Agent 并行：T07 35.5s / 2 子 / 2 launches；MA01 37.3s；MA02 34.2s；并行转换无重复 discovery（每个 Browser handle 一次）。
- 未做进一步激进优化（如缓存签名/跳过验证/硬编码文件名校验），因会削弱身份与信任安全。
