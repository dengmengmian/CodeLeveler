# 参与 CodeLeveler 开发

[English](CONTRIBUTING.md) · [项目首页](README.zh-CN.md)

## 本地构建

用 rustup 管理 Rust，在仓库根目录运行以下命令。工具链版本由 [`rust-toolchain.toml`](rust-toolchain.toml) 固定。

```sh
rustup show active-toolchain
cargo build --locked -p leveler-cli --bin leveler
cargo run --locked -p leveler-cli -- --version
```

## 本地运行桌面端

见[桌面端构建说明](products/codeleveler/desktop/README.md)。

## 修改与验证

1. 修 Bug 先复现。写一个最小回归测试，确认它因预期问题失败。难以用单测覆盖的行为可用可复现的手动步骤或集成测试。
2. 修改后重跑目标测试，按影响扩大到相关包或测试目标。在仓库根目录运行 `./dev help` 查看开发命令，验证范围见 [`AGENTS.md`](AGENTS.md#验证策略)。
3. 公开命令、配置项或契约变化时，同步中英文文档。纯文档改动检查链接，并对照实际命令或配置核实示例。

PR 写清问题、改动和实际验证。Bug 修复附平台和复现步骤。界面改动附截图或可重复的操作步骤。

产品目标与验收维度见[产品质量目标](docs/PRODUCT_QUALITY.zh-CN.md)。

## 专项收尾与交接

多步骤专项收尾时，报告必须记录：实际修改的工作区、Branch / Worktree、当前 HEAD、是否已提交、是否已合入目标主线、是否已推送、构建产物来自哪个 Commit、本地安装是否更新、测试证据对应哪个 Commit，以及是否存在未归集的有效代码或其他并行任务的改动。

`IMPLEMENTATION COMPLETE`、`VALIDATION COMPLETE`、`COMMITTED`、`INTEGRATED`、`INSTALLED` 和 `RELEASED` 是不同状态，不能互相替代。代码完成但未合入目标主线时标记 `NOT INTEGRATED`，不得写成“全部完成”。日常提交不要求额外手续。

专项同时保留 `RESULT.md` 和静态 `audit.html`。HTML 报告离线可读，包含 Commit、构建身份、Gate 状态、真实证据链接和剩余风险，不覆盖历史 FAIL / PARTIAL / BLOCKED 结论。

## 反馈问题

Bug、兼容性问题、功能建议和文档反馈可用 [Issue 表单](https://github.com/dengmengmian/CodeLeveler/issues/new/choose)。报告 Bug 时带上 `leveler --version`、系统和架构、预期与实际结果、可分享的最小复现。安全漏洞按[安全策略](SECURITY.md#reporting-a-vulnerability)私下报告。
