# Real Provider & Real Product Acceptance

日期：2026-12-22（本机 macOS Darwin 25.6.0 arm64，worktree 独立调试构建；未替换 `/opt/homebrew/bin/leveler`）。
真实 Provider：DeepSeek `deepseek/deepseek-flash`，openai_chat，`base_url=https://taotoken.net/api/v1`，密钥由生产 `api_key_env = "DEEPSEEK_API_KEY"` 解析。测试代码不打印密钥；每次验收生成 fresh 随机口令（`ZEPHYR-…` / `ORCHID-…`），不使用用户真实数据或旧会话内容作 canary。

## 1. App Runtime 真实闭环（`mindspace_real_provider`）

命令：

```bash
cargo test -p leveler-app --test mindspace_real_provider -- --ignored --nocapture --test-threads=1
```

隔离：`LEVELER_HOME`、临时 config/Vault/state/workspace 都在临时目录；明确 `init_space` 并绑定 workspace。

断言（真实模型输出，不是 scripted provider）：
1. 向真实 Session 提交包含随机口令与验收命令的持久事实；turn 正常结束。
2. 后台 Capture 真实模型调用产出 MKP observation；真实 Dream 模型调用产出结构化 Proposal；Proposal 出现在 MindSpace state（必要时审批）。
3. 经 `MindSpaceService::commit_proposal` 提交生成 Vault 文件，内容包含随机口令。
4. `service.recall(codename)` 返回包含口令的 committed node 与 Source refs。
5. 新建无历史 Session，只提问“真实验收代号是什么”，模型回答包含同一随机口令——证明真实 prompt 中携带了 MindSpace recall brief。
6. legacy `memory/` 未被创建。

结果：PASS（本机运行；最终日志 `evidence/final-real-provider.log`）。首次实现在 github 远端可用时间内完成 ~30–41s。

## 2. 真实产品二进制 + Daemon + CLI（`mindspace_real_product`）

命令：

```bash
cargo test -p leveler-cli --test mindspace_real_product -- --ignored --nocapture --test-threads=1
```

该测试使用 Cargo 构建的真实 `leveler` 二进制（`CARGO_BIN_EXE_leveler`）：
- `leveler mindspace init --vault ... --state ...` 初始化临时 Vault/state；
- 启动 `leveler serve --ready-json`，通过真实本地 socket `LocalSocketRuntimeClient` 创建 Session 并提交持久事实；
- 等待 Capture/Dream/外部计划完全结算后，用真实二进制 `leveler mindspace proposals approve --hash ...`（若 pending）与 `mindspace proposals commit --json` 提交；
- 新 Session 在 live daemon 上通过真实模型提问，回答包含 fresh 口令；
- 断言 legacy `memory/` 未创建。

结果：PASS（最终日志 `evidence/final-real-product.log`）。**诚实记录重试**：真实模型输出存在随机性，早先几次运行曾在“proposal 是否携带完整口令/静默等待”断言失败；测试改为等待 Capture inbox 归档完成并读取完整 proposal 集，同时在 prompt 中明确要求逐字符保留新鲜口令，之后真实产品运行通过。该重试反映模型行为差异与测试同步点，不隐藏为确定性保证；最终判定以 `final-real-product.log` 的真实输出为准。

## 3. 未验证 / 不宣称

- 未用真实 Obsidian GUI；未运行 R3 TUI/Desktop MindSpace 页面。
- 未在 Windows/Linux 真机跑真实 Provider/Product；仅本机 macOS。
- 未测试真实 Provider 超时/断网在 MindSpace Dream 进程内的长时故障注入；确定性 mock 503 路径已测，真实超时行为复用 Provider 层既有 Transport 超时语义。
- 真实模型输出不作为安全/完成证据：安全与提交正确性由 Host 断言、状态机、文件字节与 CLI 退出结果证明。
