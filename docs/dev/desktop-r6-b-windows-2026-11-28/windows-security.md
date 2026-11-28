# R6-B Windows 文件系统与安全

日期：2026-11-28  
状态：进行中（本文件在测试完成后更新为最终证据）

## 1. 威胁模型

- 模型与工具输入是不可信路径来源；恶意仓库内容可诱导模型读写工作区外或设备对象。
- 受限 Shell 以 Low integrity 运行，只能写入被标记为 Low 的根；受保护路径保持 Medium。
- 同机其他标准用户不得读取本用户的配置、Session、Memory、媒体和凭据。
- Artifact/媒体/工具输出只能按 Session/ToolCall 身份与内容哈希读取，不能由文件名穿越。

## 2. 现有控制

| 层 | 控制 | 位置 |
| --- | --- | --- |
| 路径解析 | 词法归一 + canonicalize + 根边界复检 | `leveler-execution/src/workspace.rs` |
| Windows 别名 | 拒绝保留设备名（CON/NUL/COM1…/CLOCK$、含扩展名与上标数字）、ADS（`name:stream`）、尾随点/空格、`\\.\` 设备命名空间与 `\\?\GLOBALROOT` 类 verbatim 前缀 | 本轮新增，`reject_windows_aliases` |
| 凭据路径 | `.env`、`.git`、`.ssh`、`.aws` 等按大小写不敏感组件拒绝 | `Workspace::check_sensitive` |
| 写围栏 | Low integrity + mandatory label，受保护根 Medium；Job Object 终止后代 | `leveler-win-confine`、`leveler-execution/src/command.rs` |
| IPC | named pipe DACL 仅当前用户 SID；校验对端 SID/PID | `leveler-win-local-ipc` |
| 私有文件 | `private_fs` 在 Windows 依赖用户 Profile ACL（当前无显式 DACL 设置） | `leveler-core/src/private_fs.rs` |
| 媒体 | 内容寻址；`read_regular_file` 拒绝 symlink/reparse；sweep 不跟随链接 | `leveler-media/src/lib.rs` |
| Artifact | Session 绑定的 ToolCall 记录；分页按记录读取 | `leveler-app` 工具输出查询 |

## 3. 路径用例矩阵

| 用例 | 期望 | 结果 |
| --- | --- | --- |
| 普通绝对/相对路径 | 工作区内可读写 | 待验证 |
| `..` 遍历 | 拒绝 | 待验证 |
| 不同盘符 | 工作区外写入拒绝；读取按模式 | 待验证 |
| UNC `\\server\share` | 写入 scope 外拒绝 | 待验证 |
| `\\?\C:\...` | 越界拒绝；内部 canonical root 可用 | 待验证 |
| 大小写差异 | canonicalize 后仍绑定同一根 | 待验证 |
| Unicode/中文/空格 | 正常读写 | 待验证 |
| 长路径 | 行为记录（\\?\ 支持，Win32 260 限制） | 待验证 |
| 保留设备名（CON/NUL/COM1/LPT9/CONIN$） | 拒绝 | 待验证 |
| ADS `file.txt:stream` | 拒绝 | 待验证 |
| 尾随点/空格 `.env.` / `.env ` | 拒绝（防凭据 denylist 绕过） | 待验证 |
| Junction/Symlink 越界 | 拒绝且不跟随 | 待验证 |
| 根目录被替换/链接交换 | 读写前复检失败 | 待验证 |
| Artifact 跨 Session | NotSaved | 待验证 |
| Artifact 分页/大输出 | 完整、无丢失、字节边界 | 待验证 |
| 媒体去重/孤儿/清扫/占用 | 按 R6-A 语义 | 待验证 |
| Junction 植入媒体 store | 不读取、不删除目标 | 待验证 |
| SQLite WAL/重启/占用 | 正常恢复 | 待验证 |
| 配置 ACL | 仅当前用户/SYSTEM/Administrators | 待验证（无纯标准用户） |

## 4. 已观察事实

- `C:\Users\code\.leveler` 与 `config.toml` 的 ACL 为继承的 `SYSTEM`、`BUILTIN\Administrators`、`DESKTOP-6EGC57E\code` 全控制；没有其他标准用户 ACE。
- 本账号的 Administrators 是 deny-only、Medium 完整性；非提升进程不使用该组权限。
- 无第二标准用户，故“另一标准用户读取被拒”只能以 ACL 结构证明，无法以第二令牌实测；此项标记环境限制。
- `private_fs`/媒体 `restrict_file` 在 Windows 为 no-op；依赖 Profile ACL。是否存在需要显式 DACL 的路径，待本轮结论。
- Junction 语义（Rust 探针，`evidence/junction-probe.txt`）：`mklink /J` 在标准用户可成功；`symlink_metadata` 报 `is_symlink=true`，`canonicalize` 解析到目标（verbatim `\\?\`）。因此媒体 `read_regular_file` 与 workspace 的 canonicalize 边界都会拒绝/不跟随。
- 新增 `Workspace::reject_windows_aliases`（Windows，非 Full）拒绝：
  - 保留设备名：CON/PRN/AUX/NUL/CONIN$/CONOUT$/CLOCK$，含扩展名、尾随空格、COM¹/²/³/LPT¹/²/³；
  - ADS：任何组件包含 `:`；
  - 尾随点/空格（Win32 会静默去掉，可把 `.env.` 变成 `.env`）；
  - `\\.\` 设备命名空间与 `\\?\GLOBALROOT` 等通用 verbatim 前缀。
  - 普通 `\\?\C:\...` canonical 内部路径、UNC、不同盘符仍由既有 scope/canonicalize 规则处理；Full access 保持无限制。


## 5. 待执行测试

```
cargo test -p leveler-execution --lib windows          # 路径/命令 Windows 单元
cargo test -p leveler-execution --test windows_security_canary -- --ignored --nocapture --test-threads=1
cargo test -p leveler-tools windows_ -- --nocapture
cargo test -p leveler-app --test tool_output_query -- --nocapture
cargo test -p leveler-app --test image_attachment -- --nocapture
cargo test -p leveler-media --lib -- --nocapture
cargo test -p leveler-app --test windows_permission_v2_acceptance -- --ignored --nocapture --test-threads=1
cargo test -p leveler-tools --test secret_windows_acceptance -- --ignored --nocapture --test-threads=1
```
