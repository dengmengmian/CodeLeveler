# Linux 条件验收

## 1. 环境检测（只读）

| 项 | 结果 |
| --- | --- |
| 宿主内核 | macOS Darwin 27.2.0 arm64（Apple M4 Max）；不是 Linux |
| 虚拟化/容器工具 | `docker`（Client 存在，daemon 未运行：`Cannot connect to the Docker daemon`）、`utmctl`（`utmctl list` 仅表头，无 VM）；`podman/colima/limactl/multipass/qemu/prlctl/VBoxManage/virsh/tart` 均缺失 |
| 已授权 Linux VM/裸机 | 未检测到 |
| 容器替代结论 | 即使启动容器也仅能覆盖部分无头场景，不能替代完整桌面/OS 生命周期，故不作为真实 Linux 验证；不模拟 PASS |

## 2. 代码/配置/确定性检查

| 检查 | 结果 |
| --- | --- |
| `cargo test -p leveler-browser --lib linux` | 1/1 PASS（Linux desktop entry preset/sandbox 不可启动） |
| `cargo test -p leveler-browser --lib desktop_entry` | 3/3 PASS（Exec 引号/字段码/TryExec/user desktop entry unverified 不自动） |
| Linux 平台实现 | `platform.rs` 共享预设/Desktop Entry 解析、`linux_system` 输入、sandbox 不启动；无 Linux 专用第二 Runtime/产品分支 |
| 交叉 `cargo check -p leveler-browser --target x86_64-unknown-linux-gnu` | FAILED（环境）：`cc-rs` 找不到 `x86_64-linux-gnu-gcc` 交叉 C 编译器；不是产品代码编译失败。目标 target 已在 rustup 安装 |
| Linux 真机浏览器/Headed/Headless/Profile/Server/Desktop/TUI | 未执行 |

## 3. 结论

**`LINUX_REAL_VALIDATION = DEFERRED`；`LINUX_OVERALL_CLOSURE = DEFERRED`。**

不将确定性解析测试或未来容器无头冒烟冒充 Linux 真机验收。后续在授权真实 Linux VM/裸机上的最小计划：准备可重复的 Ubuntu 桌面/无头快照与隔离 `LEVELER_HOME`；安装可信 Chrome/Chromium 与可选 Edge；执行 `browser list/rescan/test`、头/无头与持久/临时 Profile、真实 Provider 表单/账号/恢复/取消实验、CLI/TUI/Server、Desktop（Linux 桌面）、Host SIGKILL/孤儿清理、性能/资源/回归门禁。Linux 缺失不阻塞 macOS R4 结论。
