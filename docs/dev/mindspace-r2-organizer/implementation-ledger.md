# R2+ Implementation Ledger

原则：复用 R2 既有 CaptureStore / ConsolidationStore / ProposalStore / Commit Authority /
StateStore / FTS Index；新增代码只负责组织规划、语言/目录策略、确定性质量门、布局迁移、
Watcher 触发与评估。默认 `[mindspace].enabled=false` 不变。

## 1. `capabilities/leveler-mindspace`

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `src/layout.rs`（新） | `VaultSystemDir`、`VaultLayout`（English/LegacyZh/Mixed）、`detect_layout`、`plan_layout_migration`、`migrate_layout`、`LayoutMigrationPlan/Conflict/Outcome`；NFC/大小写路径碰撞与路径限定链接扫描 | 英文系统目录规范、旧 Vault 兼容检测、dry-run/冲突/显式迁移/回滚 |
| `src/vault.rs` | `DEFAULT_VAULT_DIRS` 改为英文、`HOME_FILE_NAME=Home.md`、`LEGACY_*` 保留；`init_layout` 按检测布局创建（Mixed 拒绝、旧布局保持、不创建 `.obsidian`）；`detect_layout/layout` | 新 Vault 英文布局；旧中文 Vault 不强制重命名；防止双布局写入 |
| `src/state.rs` | `rename_top_level_paths(space_id, mappings, changed_at)` 事务更新 nodes.path 并追加 path_history | 迁移保持 Node ID/Revision/Relation，索引可重建 |
| `src/service.rs` | `layout()`；`StatusReport.layout` | 诊断/CLI 可见当前 canonical 布局 |
| `src/secret.rs` | 新增自然语言凭据赋值检测（英/中文 `password is`/`密码是` 等，多字符类阈值 + 占位词排除）及单测 | 真实样例中文密码泄漏防御；保持普通 prose 不误报 |
| `Cargo.toml`/`src/lib.rs` | 新增 `unicode-normalization` 依赖与 layout 导出 | 文件名 NFC 冲突检测（已在 workspace 锁定依赖中） |
| `tests/layout_compatibility.rs`（新） | 新 Vault 英文目录、旧布局保持/迁移/身份/Revision/Wikilink/路径历史/索引、冲突阻断、Mixed 拒绝、待处理提案阻断 | 迁移与兼容回归 |
| `tests/obsidian_compat.rs`（新） | 中英文文件名+英文目录、未知 YAML/wikilink/rename/move、`.obsidian` 忽略、外部编辑与 proposal 冲突 | Obsidian 兼容确定性验收 |

## 2. `products/codeleveler/leveler-app`

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `src/language.rs`（新） | `Language` 解析（env→config→locale→zh）与纯函数 `resolve_with`、单测 | 复用现有规则；组合根可解析；`leveler-mindspace` 不依赖 TUI/Desktop |
| `prompts/mindspace/knowledge-organizer-v1.md`（新） | 版本化 Organizer 系统 Prompt 资产 | 决策契约、分类、命名、语言、字段规则、证据/安全 |
| `prompts/mindspace/knowledge-evolution-v1.md`（新） | 版本化演化规则资产 | 先查重补强、最小补丁、冲突/替代/时间有效性/关系语义 |
| `prompts/mindspace/knowledge-organizer-v1.schema.json`（新） | 版本化 JSON Schema 资产（`include_str!` 加载） | 结构化契约唯一资产，deny unknown fields 双保险 |
| `src/mindspace/quality.rs`（新） | 8 类 `QualityGate`、语言/文件名/subject/路径 key/标题剥离/规范化工具与单测 | 确定性 Gate，模型不能自报通过 |
| `src/mindspace/organizer.rs`（新） | payload 构建（目录概况、FTS 相似节点、关系、语言快照）、宿主分类路径、规范化决策、ID/风险/补丁/关系校验、suppression/secret/语言/命名/去重门 | Organizer 逻辑；不新增状态机 |
| `src/mindspace/dream.rs` | 移除旧 R2 内联 prompt/normalize；`StoredPlan` 增加可选 prompt/evolution/language/assessments 且兼容 schema 1；`request_plan` 使用版本化资产；`apply/settle/mark/cited/summary` 复用 R1；assessment 证据结算 archived | 保持旧持久计划原样恢复；新计划可追踪版本；复用队列/租约/Proposal |
| `src/mindspace/mod.rs` | Dream 捕获语言快照；调用 organizer payload/normalize；activity `last_plan_decisions`；Watcher 生命周期与公开诊断/启停接口；route detail 输出语言/布局 | 组合根编排；任务中配置变化不影响快照 |
| `src/mindspace/watcher.rs`（新） | `notify` 递归监听、200ms 尾沿去抖/2s 上限、256 路径上限与 Rescan/错误转全量、`.` 目录与非 `.md` 瞬时文件过滤、state-consistent 自写过滤、Busy 重试、启动全量对账、`WatcherStatus` | 文件变更触发；不建立第二提交 Authority；溢出/重启恢复 |
| `src/mindspace/organizer_eval.rs`（新，`cfg(test)`） | 124 样本确定性 Gates 评估；ignored 真实 Provider A/B 评估（新旧 prompt、token/延迟/质量指标、并发限流） | 可重复组织质量与成本证据 |
| `tests/fixtures/mindspace_organizer_samples_v1.json`（新） | 124 条标注样本（zh 62/en 62，17 类场景） | 带明确标注的混合知识评估集 |
| `tests/mindspace_language.rs`（新） | 真实 App+Mock Provider：zh/en 生成、配置热重载、已有笔记稳定、任务中语言变更快照 | 语言契约与不可变快照 |
| `tests/mindspace_watcher.rs`（新） | 真实 FSEvents + App：初始全量、新建/外部编辑、去抖合并、自写过滤、停止期间修改后重启对账、无重复身份 | Watcher 真实验证 |
| `tests/mindspace_integration.rs` | 更新 R2 mock 为新 Organizer 决策/英文路径；新增 no_op/defer/conflict 不写 Vault/activity 证据测试 | R2 行为继承与新决策验证 |
| `tests/mindspace_scheduler.rs`/`mindspace_real_provider.rs` | 适配 Organizer JSON/英文布局；zh 真实验收断言中文文件名+英文目录 | 真实 zh 验收 |
| `Cargo.toml` | 新增 `notify = "8.2.0"`（锁定解析 8.2.2）、`unicode-normalization` | Watcher OS 事件与 NFC 校验 |

## 3. `products/codeleveler/leveler-cli`

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `src/cli.rs`/`src/mindspace_cmd.rs` | 新增 `mindspace migrate-layout [--apply] [--json]`，默认 dry-run；status 输出 layout | 用户显式迁移入口；冲突时非零失败 |
| `tests/mindspace_commands.rs` | 更新英文目录断言；新增 dry-run/apply/身份保持/冲突阻断 CLI 真实二进制测试 | CLI 契约 |
| `tests/mindspace_real_product.rs` | 配置 `lang="zh"` + `LEVELER_LANG=en` 环境覆盖，英文 prompt/查询；断言英文目录/ASCII 文件名与真实 daemon/CLI 提交召回 | 真实 en 产品验收 |

## 4. 文档与依赖

- `docs/MEMORY.md` / `docs/MEMORY.zh-CN.md`：R2+ 英文目录、迁移命令、语言配置、watcher 说明。
- `docs/dev/mindspace-r2-organizer/*`：本报告与全部设计与证据。
- `.gitignore`：允许本轮 `docs/dev/mindspace-r2-organizer/` 报告与小证据日志入库。
- 依赖：仅新增 `notify`（Watcher OS 事件）与直接声明 `unicode-normalization`（已存在传递依赖）；未引入图/向量数据库或新的持久状态机。
