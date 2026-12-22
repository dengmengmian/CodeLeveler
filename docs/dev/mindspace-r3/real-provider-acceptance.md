# Real Provider Acceptance

真实 Provider 使用环境中已有的 `DEEPSEEK_API_KEY`，配置通过生产 `api_key_env` 路径解析；代码与日志不读取/打印密钥值。所有测试使用隔离临时 HOME/Vault/state，不触碰真实用户数据。

## 1. R3 真实 Desktop 闭环（最终候选）

见 [real-desktop-acceptance.md](real-desktop-acceptance.md) 第 1 节。

关键证据：
- `evidence/desktop-real/r3-real-evidence.json`（`passed: true`）
- `evidence/desktop-real-run-final.log`
- 中文任务：`ZEPHYR-...`；英文任务：`ORBIT-...`
- 中文生成文件：`01-Projects/R3真实验收代号与验收入口.md`（英文系统目录 + 中文文件名/正文，符合 `lang = "zh"`）
- 英文知识生成文件：`01-Projects/R3发布验收-ORBIT-....md`（真实模型英文回答/知识）
- 审批详情 `has_evidence=true`、`has_diff=true`；批准/提交后 Vault 文件真实存在且内容包含对应代号。
- 新 Session（无 transcript 历史）询问中英文代号，真实模型回答同时包含两个代号，证实 Recall 使用提交后的 Node/Source。
- 隔离 HOME 下 `legacy_memory_files = 0`，无 Legacy 双写。

## 2. R2 真实 Provider 既有闭环（最终候选）

命令：`cargo test -p leveler-app --test mindspace_real_provider -- --ignored --nocapture --test-threads=1`
证据：`evidence/real-provider-r2-legacy.log`
结果：1 passed（真实 DeepSeek 模型；Capture→Dream→Organizer Proposal→批准/提交→Vault 中文文件名→跨 Session recall；未创建 legacy memory）。运行日志仅保留编译/测试结果与耗时，无密钥。

**真实运行波动披露**：在最终候选上首次重跑该 R2 真实测试时失败（`evidence/real-provider-r2-legacy-final.log`）：真实模型给出的 `create_new` 目标路径 `01-Projects/R2 真实验收.md` 被 Organizer `dedup_gate` 以 “already exists on disk” 拒绝，测试于 Dream failed 断言处停止；随后同一候选立即重跑（`evidence/real-provider-r2-legacy-final-retry.log`）通过（96.40s）。失败日志未删除；由于临时 Vault 随测试清理，未能保留当时磁盘现场，根因标记为保守/未完全定位（Organizer 的既有安全门禁行为真实拒绝，非伪造成功）。R3 真实 Desktop 完整验收在同候选上通过，未被此波动影响。

## 3. 语言与产物说明

- `lang = "zh"` 时自动生成文件名/正文需包含中文；fixture 测试曾因英文文件名被 language gate 拒绝（符合现有语言配置行为），真实模型在中文任务中自然生成中文文件名；英文任务真实响应用英文并生成对应知识内容。
- 模型自由文本不构成控制流：审批、提交、冲突与状态只依据 typed 命令和宿主确定性检查。

## 4. 限制

- 真实 Provider 网络可用性、延迟与输出内容依赖环境；本次候选运行在可用网络下成功。
- 仅验证配置的 DeepSeek 兼容端点（`https://taotoken.net/api/v1`，`deepseek/deepseek-flash`）；其他 Provider 按协议层契约支持，未在 R3 单独实测。
