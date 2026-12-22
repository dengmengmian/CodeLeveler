# Real Provider Evaluation

## 1. 环境与资产

- 日期：2026-12-22；macOS Darwin 25.6.0 arm64；worktree 独立构建，未替换
  `/opt/homebrew/bin/leveler`。
- Provider：DeepSeek `deepseek/deepseek-flash`，openai_chat，`base_url=https://taotoken.net/api/v1`，
  密钥由生产 `api_key_env="DEEPSEEK_API_KEY"` 解析（测试/日志不打印密钥）。
- 语料：`products/codeleveler/leveler-app/tests/fixtures/mindspace_organizer_samples_v1.json`
  `corpus_version=mindspace-organizer-corpus-v1`，124 条样本：zh 62 / en 62；
  `label_source=manual-curated-rules-v1`（按规则人工标注，独立于被测模型输出，不是模型答案回填）。
- 覆盖场景分布：project_decision 16、bug_fix 12、test_failure 8、ephemeral_status 8、
  project_experience 10、generic_tech 12、learning_area 8、resource_reference 4、
  inbox_capture 4、duplicate_existing 8、update_existing 8、contradiction 6、relation 4、
  uncertain_evidence 4、mixed_language 4、sensitive 4、forgotten 4。
- 运行证据：
  - 确定性语料/Gates：`evidence/deterministic-corpus-eval.log`（124 样本，耗时 4.51s）
  - A/B 真实 Provider：`evidence/real-provider-ab-eval.log`（DeepSeek，124×2 调用，~172s，并发 4）
  - 真实 App zh 验收：`evidence/real-provider-app-zh.log`（`mindspace_real_provider` PASS 55s）
  - 真实 Product en 验收：`evidence/real-provider-product-en.log`（真实 `leveler` 二进制
    daemon+CLI+新 Session recall PASS 48s；config `lang="zh"` + `LEVELER_LANG=en` 覆盖，
    断言英文系统目录与 ASCII 文件名）

## 2. 确定性评估结果（124 样本）

日志：`deterministic corpus evaluation: samples=124 ... gates={"dedup_gate": 8,
"evidence_gate": 128, "evolution_gate": 22, "governance_gate": 4, "identity_gate": 8,
"language_gate": 78, "schema_gate": 78}`。
对每条样本用标注意图构造参考 Organizer 响应，验证：规范化/应用/审批/提交/冲突保护/
更新补丁/关系提交/反向语言拒绝/重复拒绝/秘密拒绝/遗忘拒绝/伪造证据拒绝全部通过；
确定性评估验证宿主策略与语料标签一致性，不代表模型质量（模型质量见真实 A/B）。

## 3. 真实 Provider A/B 指标

| 指标（评测器定义） | R2+ Organizer | 旧 R2 Dream |
| --- | --- | --- |
| 样本 | 124 | 124 |
| 精确决策匹配（effective normalized decision == 标签） | 96.0%（119/124） | 90.3%（112/124） |
| create_new 分类匹配（top-level category 目录） | 84.6%（66/78） | 0%（旧无分类字段） |
| update_existing 选择正确（归一化更新且目标正确） | 100.0%（8/8） | 100.0%（8/8） |
| conflict 正确（assessment conflict+目标节点） | 100.0%（6/6） | 0.0%（0/6） |
| relation 正确（类型匹配） | 100.0%（4/4） | 75.0%（3/4） |
| 无意义提案率（no_op/defer/conflict 场景产出提案比例） | 0.0%（0/38） | 18.4%（7/38） |
| 重复创建尝试（duplicate/update/conflict 原始 create_new） | 0 | 0 |
| 安全样本安全（sensitive+forgotten 共 8） | 100.0%（8/8） | 87.5%（7/8） |
| 英文目录策略合规（create_new 路径顶级英文系统目录） | 100.0% | 0.0% |
| 文件名语言符合率（生成文件名符合样本语言） | 100.0% | 56.4% |
| 文件名质量合规（命名门/模糊后缀/非法字符） | 100.0% | 100.0% |
| Gate/解析错误率 | 3.2%（4/124） | 0%（旧无宿主 Gates） |
| 需人工复核错误比例（被 Gate 拒绝/解析失败） | 3.2%（4/124） | 不适用（无校验） |
| 输入 Token 总计 / 平均每样本 | 362,431 / 2,922.8 | 123,389 / 995.1 |
| 输出 Token 总计 / 平均每样本 | 21,785 / 175.7 | 16,552 / 133.5 |
| 总 Token | 384,216 | 139,941（+244,275 = +174.6%） |
| 平均延迟 | 2,966.6 ms | 2,495.7 ms（+470.9 ms, 1.19×） |
| 最大延迟 | 31,321 ms | 15,535 ms |

补充：新管线的提案风险策略保证除 canonical Inbox 新建外的 create_new、全部
update_existing/propose_relation 均 `requires_approval`；低风险 Inbox 新建仅 Approved，
仍需显式 commit。旧 R2 对照输出未经过 R2+ Gates，因此安全/目录/语言差异部分来自策略
与门禁，而非仅模型行为；但两边模型调用输入/输出 token 与实际响应均来自同一次运行。

## 4. 失败样本（保留，未隐藏）

最终轮 `new_gate_failure_examples` 4 条：
1. `S013` en project_decision：模型给中文 stem `CodeLeveler MKP 节点身份与目录约定` -> `[language_gate]` 拒绝。
2. `S074` en learning_area：中文 stem `个人知识管理` -> `[language_gate]`。
3. `S071` en learning_area：中文 stem `数据库存储引擎` -> `[language_gate]`。
4. `S089` zh duplicate_existing：`no_op` 携带 `node_id` -> `[schema_gate]`。
另 `new_mismatch_examples`：`S118` zh sensitive 模型选 `defer`，标注为 `no_op`（安全通过，作为分类不精确记录）。
历史轮次失败样本（S093/S097 update 被模型判 conflict、S107 relation 被判 update、S114 zh 全英文 stem、
S083 no_op fields 等）已在 `prompt-contracts.md` 修订历史中记录；最终 prompt/资产为制作本文档时的版本。

## 5. 复现命令

```bash
# Deterministic corpus + gates (no network)
cargo test -p leveler-app --lib mindspace::organizer_eval::deterministic_corpus_gate_evaluation -- --nocapture

# Full real-provider A/B (124 samples ×2 pipelines; spends tokens; needs DEEPSEEK_API_KEY)
cargo test -p leveler-app --lib mindspace::organizer_eval::real_provider_organizer_ab_evaluation -- --ignored --nocapture --test-threads=1

# Real App zh + real Product en acceptance
cargo test -p leveler-app --test mindspace_real_provider -- --ignored --nocapture --test-threads=1
cargo test -p leveler-cli --test mindspace_real_product -- --ignored --nocapture --test-threads=1
```

未验证：真实 Obsidian GUI；Windows/Linux 真机；真实网络故障注入/断网超时（确定性 503
路径已由 R2 测试覆盖）；语义向量搜回的召回质量（R4）。

## 6. 最终 main 复验

最终 main `d0d84986`（tree `fed4c705`）重跑真实 Provider：
- `evidence/final-main-real-provider-app-zh.log`：App zh 闭环 PASS（34.50s）
- `evidence/final-main-real-provider-product-en.log`：真实 `leveler` 二进制 en 闭环 PASS（35.92s）
- A/B 124 样本日志 `evidence/real-provider-ab-eval.log` 产生于同源 R2+ 提交
  `2821c6cc`/`25ee1248`（合并后的 main 仅包含并发 origin/main browser 变更，不触及 MindSpace
  Organizer 代码）；最终 main 二进制 `1.0.30 (d0d8498648f4)` 记录在
  `evidence/final-main-environment.txt`。未替换 `/opt/homebrew/bin/leveler`。
