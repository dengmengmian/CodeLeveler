# Implementation Ledger

## 工作区与提交

| 项 | 值 |
| --- | --- |
| 实施 Worktree | `/Users/mengmian/Develop/app/CodeLeveler-mindspace-ui-v1-2`（验证并合入后已清理） |
| 实施 Branch | `mindspace-ui-v1-2`（合入后已删除本地分支） |
| 起点 main | `4d6ae85c4fb0c2d54b8612fc584aa63f2bcbb2dc` |
| 设计祖先 | `26c9e166`、`a23ad06e`；设计分支 `mindspace-ui-v1-2-design` 与原 worktree 保留 |
| 完成 Source Commit | `a049d37b7d8efba2edd431c30ce320ea925b4997` |
| Source Tree | `4cb41b8ad0713757377a0be49d595e6050ad9b44` |
| 本地 main 集成 | `git merge --ff-only mindspace-ui-v1-2`；未 force / reset / stash |
| 本报告/docs | 位于 main 上的本地 docs-only 提交；不改源码树 |
| 安装 | 未替换 Homebrew 目标二进制 |

## 阶段提交

| Commit | Tree | 内容 |
| --- | --- | --- |
| `d7209d53b0b20039ed5b320e67e8b313480cc069` | `a4a13e19af0c2f8828b5331228f0ae6004e443ce` | feat(mindspace): add typed file operations and vault recovery protocol — 8 个新协议命令、schema、Bridge/IPC allowlist、Rust `files.rs`、目录投影、权威测试 |
| `7b8273420be76661de7f45e7da4bc27b49c1d510` | `529170337ae54c947405d08c3333fec5a21bef5e` | feat(mindspace): implement UI V1.2 markdown editing files and force graph — Frontmatter/YAML/highlight vendor、Frontmatter/Markdown/Editor/Note/Workspace/Graph/CSS、IPC 与通知文档 |
| `a049d37b7d8efba2edd431c30ce320ea925b4997` | `4cb41b8ad0713757377a0be49d595e6050ad9b44` | test(mindspace): add real Electron UI V1.2 acceptance suite — 1225 行隔离真实 Electron 验收脚本 |

以上提交作者/提交者均为本地 Git 用户，无 AI/Codex trailer。

## 主要改动范围

- Desktop：`products/codeleveler/desktop/src/mindspace/{frontmatter,editor-adapter,note-view,workspace,graph-view,store,errors}.mjs`、`markdown.mjs`、`main.cjs`、`preload-mindspace.cjs`、`security.cjs`、`styles.css`、`scripts/build-vendor.mjs` + `markdown-deps-entry.mjs`、`package.json/lock`、`THIRD_PARTY_NOTICES.md`、单测与验收脚本。
- Rust：`capabilities/leveler-mindspace/src/{files,user,vault,lib}.rs`、`capabilities/leveler-mindspace/tests/files_ops.rs`；`products/codeleveler/leveler-client-protocol/src/{command,mindspace}.rs` 及 `schemas/*.json`；`leveler-app` 的 `r3.rs`、`projection.rs`、`interactive.rs`；`leveler-cli/src/desktop_bridge.rs`。
- 未修改设计目录与设计历史；未触碰其他 worktree/daemon/用户 Vault。

## 失败样本与修复历史（保留）

| 现象 | 根因 | 修复 / 验证 |
| --- | --- | --- |
| 初始真实笔记 `mkp_relations` 零缩进序列导致 YAML 泄漏/重复 H1 | 旧扫描器按缩进层级识别，未支持列 0 序列续行；解析失败退源码 | 重写扫描与 `yaml` 校验，`evidence/frontmatter/byte-checks.json`；10 单测 + Electron |
| 首次真实 Electron 页面 `vendor/markdown-deps.mjs` 404 | 主进程资产 allowlist 未包含新 bundle | `main.cjs` allowlist 添加，build/lint/electron 复验 |
| 选区格式浮条不出现 | 监听使用不存在的 `update.selection` | 改为 `update.selectionSet`；acceptance `keyboard_undo_redo_selection_bubble...` |
| 图片渲染成功但加载失败 | `read_mind_space_asset` 的 `max_chunks: 0` 被 desktop 校验拒绝 | 请求 `max_chunks: 1`；图片 data URL 验收通过 |
| 文件命令被 Bridge 拒绝 | `desktop_bridge.rs` 未 allowlist 新命令 | 补齐命令校验与 schema；acceptance 文件操作全组通过 |
| 嵌套文件夹路径重复 `Gamma/Gamma/Beta` | 渲染子目录拼接了过期的完整路径 | 改为 use child name；删除/恢复文件夹验收通过 |
| 通知 `consent_required` 显示成“已完成” | `describeActionResult` 对未批准状态文案错误 | 改为“等待你的明确授权，确认前不会发送外部请求”；OCR consent 验收 |
| OCR 在 `manual-zh.pdf` 未触发 | 文本层可靠时 Runtime 正确跳过 OCR | 用无文本层 `scanned.pdf` 触发真实 consent；保持产品语义 |
| 冲突重载后出现本地草稿覆盖 | 旧 adapter unmount 把 draft 写回新 note 状态 | `discardAdapterOnUnmount` 标志；重载只显示服务器版本 |
| 源模式仍隐藏 frontmatter/H1 | 装饰构建未先判断 view mode | 源模式/非法模式早返回 `Decoration.none`；源模式验收 |
| 图谱悬停/拖动 flaky | 节点仍在动画位置变动；5s 轮询重置图谱 | 快速稳定动画 + 移除周期 refreshGraph + 等待 settled；验收通过 |
| 关闭脏标签报 `nodeId is not defined` | 保存并关闭回调变量名错误 | 改为 `noteId`；build/lint/Electron 复验 |
| Main/Worktree 构建曾因 cargo 包缓存锁与离线网络阻塞 | 共享 `~/.cargo/.package-cache` 与其他任务竞争，crates.io 慢 | 使用隔离 `CARGO_HOME` + 镜像预热后 offline 运行；未终止其他任务 |
| 临时 Cargo Home 曾导致 rustfmt 检查递归扫到未修改文件 | `rustfmt` 默认遍历子模块 | 对改动文件 `--config skip_children=true` 验证；未改动文件恢复原样 |

## 清理记录

- 已清理 40 个 `.leveler-ui-v12-*` 测试 HOME、`/tmp/leveler-ui-v1-10k-fixture`、`/tmp/obs_v12`、`/tmp/ui-v12-out`、`/tmp/cargo-home-v12` 与临时日志。
- 已删除实施 worktree 与 `mindspace-ui-v1-2` 分支；保留 design worktree/分支、正式报告与 evidence、旧 Memory、用户 Vault、其他任务。
