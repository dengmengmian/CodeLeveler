# 最终 main 验证记录

## 结论

本地 main 已从 `ecd7f5ca` 安全 Fast-Forward 到已通过候选验收的 `8d54bd978e475ba057e296cbe7563bbe74f10772`（Tree `3707fd8192f7c642b05b82f821f73453cd0ea27b`）。后续仅追加 `docs/dev/mindspace-r5-1/` 报告与证据的 docs-only 提交；产品源码树与验收提交保持一致。

## Git 身份

| 项 | 值 |
| --- | --- |
| 集成前 main | `ecd7f5ca98024038f6163be6343d8af58de876c5` / Tree `e123d780acfcdab14688899a497018f7e6eff459` |
| 合并前 main 状态 | clean（无未提交并行 WIP） |
| Fast-Forward 命令 | `git merge --ff-only mindspace-r5-1-integration` |
| FF 结果 | `Updating ecd7f5ca..8d54bd97`，`Fast-forward` |
| 验收提交 | `8d54bd978e475ba057e296cbe7563bbe74f10772` / Tree `3707fd8192f7c642b05b82f821f73453cd0ea27b` |
| R5.1 原始候选 | `b625916be36debc546eede6385f48995728d6f33`（`git merge-base --is-ancestor b625916b 8d54bd97` 成功） |
| 集成 merge commit | `e518fcb90a9c44bfd9c5b3883cc88b3fec039c65`（parents `ecd7f5ca` + `b625916b`） |
| 最终文档/身份提交 | D1 `ff00c2de2b9129a0c2445018a601a487ed0bc339`（Tree `85708e9c3fb68376ce1bcc39dce2e9b8e02269ef`，报告/证据）→ 本身份补记提交（docs-only；最终 HEAD/Tree 见最终答复与 `git log -1`） |
| 是否推送 | **否**（本地 main 领先 `origin/main`；未 push/tag/release） |

最终 main 提交历史（线性）：

```text
<final docs/provenance commit>  docs(mindspace): record R5.1 final integration and identity
8d54bd97 test(tui): guard merged MindSpace event dispatch
5304cda8 docs(mindspace): track R5.1 reports and sanitized evidence
e518fcb9 Merge branch 'mindspace-r5-1' into mindspace-r5-1-integration
ecd7f5ca feat(tui): render archived tool images in a conversation gallery
b625916b test(desktop): select actionable MindSpace proposals during acceptance
```

## 产品树一致性

- `8d54bd97` → 最终 main 的 diff **仅** `docs/dev/mindspace-r5-1/`（报告/证据/二进制身份记录），不修改任何产品、协议、schema、构建或测试文件。
- 验收使用的 release 二进制在干净工作区从 `ff00c2de`（产品树与 `8d54bd97` 相同）构建：版本 `1.0.30 (ff00c2de2b91)`、107,465,920 bytes、SHA-256 `82a2806bf944cc3efe2213a223dedff61aa8bc5b14fe9a73d7ee60af4e935ca5`；稳定副本 `/Users/mengmian/Develop/app/CodeLeveler-r5-1-final/leveler`；详见 `final-provenance.md`。
- 主工作区 `git status --porcelain=v1` 最终为空。

## 最终提交源码验收覆盖

最终产品源码（`8d54bd97`）上完成的验收（日志见 `evidence/final-integration/`）：

| 类别 | 结果 |
| --- | --- |
| Workspace check（`--workspace --all-targets --all-features --locked --offline`） | PASS（0 warnings） |
| 受影响 crate clippy（`-D warnings`） | PASS（0 warnings） |
| Architecture gate（`./dev arch`） | PASS（50 packages / 64 rules / 0 ratchet） |
| Schema golden（3 schemas） | PASS 3/3 |
| Protocol | PASS 177 |
| MindSpace capability | PASS 126 |
| Runtime/domain storage | PASS 287 |
| App MindSpace/Memory selected | PASS 67 |
| CLI MindSpace | PASS 15 |
| TUI full（57 targets） | PASS 3233（44 ignored） |
| Coding Agent lib | PASS 788 |
| Organizer deterministic + prompt cost + real-provider smoke | PASS / PASS / PASS（4 samples, 100% exact, 0 gate errors） |
| Desktop unit / lint / typecheck / build | PASS 422 / PASS / PASS / PASS |
| 真实 Desktop（Electron + Bridge + Runtime + DeepSeek） | PASS（`passed=true, page_errors=[]`, 20 screenshots, 12 layout checks all 0, reload persistence, 中英文召回） |
| 真实 TUI PTY | PASS（15/15, `requests=2`） |
| Backup/Restore 与 Cutover/Rollback | PASS（Runtime 集成测试 + CLI + 真实 Desktop） |
| 历史 R5.1 结果保留 | Organizer A/B −30.94% total / −67.05% fresh / 97.6% quality / 100% safety；Obsidian 26/26；scale 1k/5k/10k + 20k raised；3×7 lifecycle A/B；完整保留于 `docs/dev/mindspace-r5-1/` |

## 未测试 / 暂缓项（NOT_TESTED / DEFERRED / NOT_RUN）

- Phase 6：24h Runtime Soak、3 自然日 Dogfood —— **DEFERRED / NOT_RUN**（未启动）。
- 完整 100 对话 / 10 编码任务 Lifecycle A/B —— **NOT_RUN**（保留 3 模式×7 任务真实结果，不冒充完整矩阵）。
- Windows / Linux、跨平台崩溃恢复 —— **NOT_TESTED**。
- 正式安装包 / 外部 Release 实验室 `release_check.py` / `rc_check.py` / 发布签名分发 —— **NOT_TESTED**。
- R5.1 历史的真实 Obsidian 26/26 与 Release 1k/5k/10k/20k 规模结果本轮未重新执行（保留历史证据，集成未修改相关路径）。
- 20k 默认全量扫描（产品默认 10k 上限，显式截断 warn）、跨语言语义召回、Desktop 首次零 CLI 初始化、完整英文 UI 本地化等见 `remaining-gaps.md`。

## 判定

- `LOCAL_MAIN_INTEGRATION = PASS`
- `FINAL_MAIN_VALIDATION = PASS`（产品树与验收提交一致，最终仅 docs-only 提交）
- `PHASE6_STATUS = DEFERRED`
- `FULL_100_10_AB_STATUS = NOT_RUN`
