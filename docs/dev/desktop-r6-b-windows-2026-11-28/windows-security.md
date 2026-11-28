# R6-B Windows 文件系统与安全

日期：2026-11-28  
状态：自动化安全专项已执行；纯标准用户跨账户读取为环境限制。

## 1. 威胁模型与结论

- 模型/工具路径不可信；Windows 设备名、ADS、尾随点/空格、junction/reparse 都可能让词法边界与真实对象不一致。
- 本轮在 `Workspace` 解析前拒绝 Win32 别名（非 Full 模式），并保留 canonical scope 复检；媒体读取拒绝 reparse；受限 Shell 由 Low integrity + Job Object 执行。
- **结论：PASS（本机可证明材料）**；跨标准用户 ACL 拒绝只能由 ACL 结构证明，无法用第二账户实测，标记环境限制。

## 2. 已执行与结果

| 检查 | 命令/证据 | 结果 |
| --- | --- | --- |
| Windows 执行层单元（含路径/Job/confine） | `cargo test -p leveler-execution --lib windows` | **81 passed / 0 failed**；新增 `windows_name_aliases_cannot_skip...` 通过 |
| 受限 Shell 真机 canary | `windows_security_canary --ignored` | **5 passed**；SEC-08 junction、SEC-13 Medium、SEC-14 WriteRestricted 通过；SEC-02/04/05B/06B 记录为已知缺口 |
| Permission Model V2 真机矩阵 | `windows_permission_v2_acceptance --ignored` | **4 passed**（`evidence/security/permission-v2.json/`） |
| Secret Broker 文件边界 | `scripts/secret_broker_windows_acceptance.ps1` | 自动项全部 ok：junction 拒绝、DACL 仅本人/SYSTEM/Administrators、无残留暂存文件、无跨文件 canary；唯一失败为“工作树干净”前置检查（提交前运行） |
| 媒体 store | `cargo test -p leveler-media --lib` | **21 passed**；新增 junction 植入用例：不读取、不删除目标 |
| Artifact 分页 | `cargo test -p leveler-app --test tool_output_query` | **1 passed**（Windows/PowerShell 大输出，完整分页到 20000 行） |
| 图片附件 | `cargo test -p leveler-app --test image_attachment` | **5 passed** |
| 预算投影 | `cargo test -p leveler-app --test budget_status` | **2 passed** |
| 路径别名单元 | `workspace::tests::windows_name_aliases...` | 拒绝 CON/NUL/COM1/LPT9/CONIN$/CLOCK$、ADS、`.env.`、`.env `、`\\.\`、`//?/`；普通名称与 canonical `\\?\C:\...` 仍可用 |

## 3. 实现要点

- `Workspace::reject_windows_aliases` 在 `resolve_for_read`/`resolve_bounded` 入口检查，Full access 保持无限制。
- `session_projection::project_workspace_path`：客户端看到普通 `C:\...`，Runtime 内部仍保留 canonical verbatim 路径。
- `WorkspaceFiles` 输出 `/` 分隔的相对路径；读取仍用解析后的绝对路径。
- 媒体 `read_regular_file` 对 `symlink_metadata().is_symlink()` 返回 false；实测 Rust 对 junction 报 `is_symlink=true`，canonicalize 到目标（见 `evidence/junction-probe.txt`）。

## 4. ACL 事实

- `C:\Users\code\.leveler` 与 `config.toml`：继承的 `SYSTEM`、`BUILTIN\Administrators`、`DESKTOP-6EGC57E\code` 全控制；无其他标准用户 ACE。
- 当前账号：Medium（`S-1-16-8192`），Administrators 为 deny-only；非提升进程不使用该组权限。
- `private_fs`/媒体 `restrict_file` 在 Windows 为 no-op，依赖用户 Profile ACL；若 Profile ACL 被外部修改，当前没有二次显式 DACL 加固。
- 无第二标准用户，无法用真实令牌证明“另一标准用户读取被拒”；设置该记录为 **环境限制 / NOT VERIFIED**。

## 5. 已知缺口

- 受限 Shell 仍可创建**原本缺失**的 `AGENTS.md`/`.leveler` 目录（SEC-02/04/05B/06B），这是既有 Windows 平台缺口，本轮未改变；已创建对象仍受 OS 栅栏保护。
- 没有显式 DACL 的私有目录加固；依赖 Profile ACL。
- 剪贴板图片在 Electron 44/本机的可读性未验证（不影响文件系统安全）。
