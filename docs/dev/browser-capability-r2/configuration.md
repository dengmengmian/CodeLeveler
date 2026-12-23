# R2 浏览器配置与向后兼容

## 兼容旧配置

```toml
[browser]
default = "chrome"   # 或 "edge" / "chromium" / "safari"
```

清理/缺省 `[browser]` 继续自动选择；现有配置无需迁移。`GlobalConfig` 校验继续拒绝拼写错误（如 `chorome`）与未定义的未知纯字符串。

## 新选择器

```toml
[browser]
default = "brave:631b35fd"   # Host 发现的稳定候选 ID
# 或 default = "my-browser"  # 自定义浏览器 id
```

候选 ID 允许 `prefix:hex`（preset/unknown/manual）及旧 `path-<product>-<hex>`；路径/命令字符串被拒绝。

## 高级手动添加

```toml
[browser]
default = "my-browser"

[[browser.custom]]
id = "my-browser"
name = "My Browser"
executable = "/Applications/My Browser.app/Contents/MacOS/My Browser"
# 可选 application = "/Applications/My Browser.app"
```

- `id` 1-64 `[A-Za-z0-9._-]`，不得与内置产品/候选 ID 冲突重复；`name` 1-120 无控制字符；`executable` 绝对路径（无 shell 命令/参数/Profile）；`application` 可选绝对路径。
- Desktop “添加浏览器”通过文件/应用选择器选择 `.app` 或 executable；macOS 从 Info.plist 解析 CFBundleExecutable/DisplayName；自动生成唯一 id；与已自动发现的可用候选重复时报错拒绝，对自动 Unsupported 的浏览器允许显式手动覆盖（不改 Skill/CUA）。
- 移除配置只改 `config.toml`：保留无关配置/其他 custom；若移除的是当前默认则清除 default 并报告 `default_cleared`；不删除应用、Profile 或进程。
- 失败语义：TOML 解析失败/校验失败明确报错不写入；并发写由现有 config_edit 串行/并发检测。

## 热生效

- `Application::reload_config` 与 `capability_availability` 将最新 `LoadedConfig.browser` 应用到共享 `Browser` 句柄（`set_configuration`），无需重启 Runtime；Live Session 保持。
- Desktop 保存默认/添加/移除后调用 bridge reload；UI 明确显示“从下一回合起生效，无需重启 Runtime”；`restart_required` 不再包含 browser。
- CLI `leveler browser list/rescan/test` 使用同一 `GlobalConfig::browser_configuration()` 与 Browser 配置路径。

## 文档与示例

`docs/USAGE.md` / `docs/USAGE.zh-CN.md`、`global_config.rs` 示例注释已同步。
