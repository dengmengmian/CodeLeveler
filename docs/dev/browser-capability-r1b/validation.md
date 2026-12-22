# R1-B 验证记录

## 命令与结果

| 检查 | 命令/方式 | 结果 |
| --- | --- | --- |
| 库单元测试 | `env -u NODE_OPTIONS cargo test -p leveler-browser --lib` | 75 passed, 0 failed |
| 确定性发现/选择 | `cargo test -p leveler-browser --test selection` | 10 passed, 0 failed |
| 真实 macOS 发现（opt-in） | `LEVELER_BROWSER_DISCOVERY_ACCEPTANCE=1 cargo test -p leveler-browser --test discovery_macos -- --ignored --nocapture` | 1 passed; 真实 LaunchServices 候选/过滤/0 进程 |
| 真实浏览器回归（opt-in） | `LEVELER_BROWSER_ACCEPTANCE=chromium PATH=<temp wrapper> cargo test -p leveler-browser --test acceptance -- --ignored --test-threads=1` | 12 passed, 0 failed |
| 默认测试集 | `cargo test -p leveler-browser` | 75 lib + 10 selection + 1 helper passed；13 真实/OS 测试 ignored（无静默 SKIP） |
| Tools | `cargo test -p leveler-tools --lib` | 472 passed, 0 failed, 3 ignored |
| App | `cargo test -p leveler-app --lib` | 783 passed, 0 failed, 2 ignored |
| Workspace tests | `cargo test --workspace --all-features --locked --exclude leveler-execution --exclude leveler-tools --exclude leveler-agent --exclude leveler-app --exclude leveler-cli` | PASS |
| Workspace check | `cargo check --workspace --all-features --locked` | PASS |
| Workspace clippy | `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | PASS |
| fmt | `cargo fmt --all -- --check` | PASS |
| 架构边界 | `./dev arch` | PASS（packages 49, rules 62, ratchet 0） |
| Desktop JS 语法 | `node --check renderer.mjs` / `node --check r1b-browser-discovery.mjs` | PASS |
| 真实 Electron Desktop | `LEVELER_BINARY=target/release/leveler node products/codeleveler/desktop/scripts/r1b-browser-discovery.mjs` | PASS（见 desktop-validation.md） |
| 真实 Provider 零配置 | 候选 release `0af443ad` 隔离运行 | PASS（见 real-provider.md） |
| 真实 Provider 默认失败 | 同上，隔离 `[browser] default="edge"` | PASS（见 real-provider.md） |
| 依赖 | `winreg 0.55` 复用 workspace 既有版本，`Cargo.lock` 仅加一行依赖关系；macOS 原生 FFI 无新增 crate | PASS |

## 10.1 确定性测试覆盖映射

| # | 场景 | 测试/证据 |
| --- | --- | --- |
| 1 | 已知浏览器正常发现 | discover 单测 + OS fixture `os_registered_known_browser_is_discovered_and_auto_selectable` |
| 2 | 非标准位置已注册浏览器 | 同上 temp 非标准路径；真实 macOS dogfood CFT LaunchServices 测试 |
| 3 | 多来源同一应用去重 | `duplicate_sources_for_one_executable_are_deduplicated` |
| 4 | 同产品不同版本/渠道 | `different_install_paths_and_channels_are_not_merged`；真实 CFT 双路径不同 id |
| 5 | 未枚举浏览器候选 | `unknown_browser_handler_is_visible_but_not_auto_executed` / unsupported Firefox/Brave |
| 6 | 非浏览器 HTTP Handler | `non_browser_http_handler_is_filtered`；真实测试屏蔽 iTerm/Downie/ima/cmux/DoubaoWork |
| 7 | 无效应用注册 | `uninstalled_registered_app_is_reported_invalid_not_selected`；Windows 解析 fixture invalid records |
| 8 | 无效 executable | `invalid_executable_is_reported_as_unavailable_with_reason`；desktop TryExec/invalid exec 测试 |
| 9 | 已卸载应用残留 | `uninstalled_registered_app_is_reported_invalid_not_selected` |
| 10 | 失效 wrapper | selection PATH broken symlink/non-exec；真实 PATH `/opt/homebrew/bin/chromium` Unverified 不自动 |
| 11 | 未信任候选不执行 | `discovery_never_executes_candidates` + selection no-exec；PATH untrusted auto=false；真实发现 0 进程 |
| 12 | 浏览器升级身份失效 | `new_install_and_removal_are_reflected...` fingerprint 变化；`identity_fingerprint` 字段 |
| 13 | 新安装浏览器重新发现 | selection `registered_app_installed_later_becomes_available_on_refresh` + PATH refresh 测试 |
| 14 | 默认不存在其他可用 | selection `configured_absent_product...`；真实 default failure 任务 |
| 15 | 显式不可用产品 | selection `explicit_unavailable_product...` |
| 16 | 默认配置不静默替换 | selection configured absent；真实 default failure 未隐式替换 |
| 17 | 旧配置向后兼容 | `browser_config` save/view 测试；真实 default="edge" 与旧 4 产品菜单；`BrowserProduct::parse` 既有测试 |
| 18 | 浏览器未安装 | selection empty report/error + unavailable_detail；Windows/Linux fixture invalid |
| 19 | Live Session 保持 | session `discovery_refresh_preserves_live_session_and_its_product` + `live_session_keeps_browser_capability...` |
| 20 | 无关浏览器不启动 | discover no-exec + 真实 Desktop/发现/Provider 运行前后 0 Chrome 进程 |
| 21 | 设置列表与工具消费同一事实来源 | `browser_config::discovered_list...` 使用同一 `DiscoveryReport`；App 使用 `Browser` 的 discovery report |
| 22 | 浏览器语言/显示名称不改变机械决策 | `localized_display_name_does_not_change_mechanical_identity` |

Windows/Linux 使用纯解析器/注册/Desktop Entry fixtures（跨平台编译）+ 平台 cfg 实现；无对应实机，标 DEFERRED（不得冒充实机 PASS）。