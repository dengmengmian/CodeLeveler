# Browser Capability R2 — Universal Browser Compatibility, Protocol Negotiation & Zero-Configuration Completion

阶段：R2（基于包含 R1-A / R1-B 成果的本地 main `9e44d328`）
状态记录时间：2026-12-22（CST）

## 结论

R2 的 macOS 工程实现与真实验收完成：未预先枚举的 Chromium 兼容浏览器可经统一候选模型进入列表，在首次真实使用/用户测试连接时用隔离临时 Profile 执行真实协议握手与能力探测，复用现有 CDP Backend；验证事实按可执行程序身份指纹缓存并在升级/替换后失效；浏览器身份/信任与发现/授权/协议验证分离；支持高级手动添加、测试连接/取消、默认切换、移除配置与中英文设置文案；CLI 提供同源诊断入口；R1 三个 Browser 工具与全部关键回归保持。Windows Authenticode 发布者校验未实现、Windows/Linux 实机未验证，整体工程状态如实标记 PARTIAL，不宣称全平台完全关闭。

最终实现提交与本地 main 集成、二进制身份、真实验收与平台缺口见 [report.md](report.md)、[integration.md](integration.md)、[final-gates.md](final-gates.md)。

## 文档索引

| 文件 | 内容 |
| --- | --- |
| [report.md](report.md) | 总报告、范围、结果与剩余风险 |
| [source-identity.md](source-identity.md) | 基线/worktree/最终候选二进制身份 |
| [implementation.md](implementation.md) | 修改范围与 Owner 归属 |
| [architecture.md](architecture.md) | Supp-C 管线在现有分层中的落地 |
| [candidate-identity.md](candidate-identity.md) | 开放候选、稳定 ID、指纹、去重与多版本 |
| [trust-model.md](trust-model.md) | 平台签名/来源/信任与权限边界 |
| [protocol-negotiation.md](protocol-negotiation.md) | 协议提示、按需验证、单飞、失败分类 |
| [capability-matrix.md](capability-matrix.md) | 协商能力、部分支持与真实浏览器矩阵 |
| [verification-cache.md](verification-cache.md) | 发现/验证/Session 三态、缓存与失效 |
| [configuration.md](configuration.md) | `[browser]` 兼容、`[[browser.custom]]` 与热生效 |
| [desktop-validation.md](desktop-validation.md) | 真实 Electron 设置页验收 |
| [real-browser.md](real-browser.md) | 真实 CFT / Brave / ego lite 验证与清理 |
| [real-provider.md](real-provider.md) | 真实 Provider 样本与指标 |
| [regression.md](regression.md) | R1 关键回归结果 |
| [performance.md](performance.md) | 确定性性能与 Provider 开销 |
| [issue-resolution.md](issue-resolution.md) | 本轮发现问题的定位/修复/复验 |
| [integration.md](integration.md) | 本地提交、main 集成与清理 |
| [final-gates.md](final-gates.md) | 最终状态门禁表与证据位置 |
| [evidence/](evidence/) | 脱敏证据、日志、截图与摘要 |

## 最终状态摘要（详见 final-gates.md）

- R2_ENGINEERING_CLOSURE：PARTIAL（macOS 全链路完成并真实验收；Windows Authenticode 发布者校验未实现、Windows/Linux 实机与交叉编译未完成，如实保留缺口）
- R2_PRODUCT_VALIDATION：PASS（macOS 真实 CFT + 真实 Brave 第三方 + Desktop/CLI + 真实 Provider）
- R2_OVERALL_CLOSURE：PARTIAL（macOS R2 产品目标与关闭条件全部满足；整体工程因 Windows Authenticode / Windows/Linux 实机缺口保留 PARTIAL，不宣称全平台关闭）
- OVERALL_RELEASE_READINESS：NOT_READY（未执行 R3/R4 发布专项，未跨平台实机验收，未 push/tag/release）
