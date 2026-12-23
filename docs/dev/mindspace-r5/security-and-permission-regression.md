# 安全与权限回归

| 边界 | 结论/证据 |
| --- | --- |
| Space 查询/读取隔离 | 既有 `r3_space_queries_reject_unknown_and_read_denied_spaces`；新增共享 state 多 Space forget/检索隔离测试；资产跨 Space get/preview/search 隔离 (`r4_assets`) PASS |
| 访问策略撤回立即生效 | 既有 runtime 读策略检查测试 PASS（未改授权路径） |
| 模型派生内容不信为 verified | `r41_visual` + 真实视觉 tests：`model_derived` / `claimed`，单工具 schema 拒伪造 asset_id/source_id/page；R5 未放宽 |
| Prompt Injection 边界 | 既有宿主校验/不可信数据注入+单工具拒绝身份字段；**对抗性真实图像 Prompt Injection 样本仍 NOT_TESTED** |
| 机密内容 | `secret` 检测、备份 manifest 不记正文（新测试）；restore/cutover 日志只写路径/哈希/计数；真实 Provider 测试 key 仅由 `api_key_env` 读取不打印 |
| 备份隐私 | 备份不自动上传；恢复 staging/state/vault 目录 0700、文件 0600；manifest 校验和防误改（非加密/非签名，防恶意篡改需 OS 权限保护） |
| Cutover 配置修改 | 原子替换 + 锁 + 整文件 TOML 校验；损坏配置不改写；无静默默认变更；路径解析拒绝绝对越界/`..` 相对路径 |
| 恢复路径/身份 | manifest 相对路径校验拒绝绝对/`..`/NUL；符号链接不复制；目标不同 Space 阻断；displaced 数据保留 |
| FullAccess Shell | **按用户明确决定保持现状，不新增 Vault Shell 写隔离/命令过滤/Deny Mount/沙箱**；文件工具既有 VaultPolicy 与知识 Commit Authority 保持不变 |
| 依赖/加密 | 未引入新外部依赖/新协议；仅启用已有 rusqlite `backup` feature（无新 crate）；未自研加密 |

**未覆盖**：Windows/Linux 权限模型；云端/多租户；备份静态加密（未自研密码学）；对抗性真实注入样本。
