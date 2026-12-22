# R1-B 发现架构

## 管线

```text
EnvSnapshot (冻结环境) ─┐
                       ├─> DiscoveryInput::system(env)
OS 只读元数据来源 ─────┘        │
                               ▼
              discover_from_input(env, input)
                 ├─ 预设/元数据分类 → DiscoveredBrowser（Registration/Candidate/Invalid/Unsupported）
                 ├─ PATH 静态候选（Unverified，auto=false）
                 ├─ 去重（canonical executable/path，保留 best source/trust）
                 └─ identity_fingerprint（path+version+size+mtime）
                               │
                 ┌─────────────┴──────────────┐
                 ▼                            ▼
        Browser 选择与启动              browser_config/Desktop/Bridge 视图
        (explicit > configured >        (同一 DiscoveryReport 投影，不启动)
         qualified OS default >
         Chrome > Edge > Chromium;
         Safari opt-in; no fallback)
                 │
                 ▼
        CdpBackend / WebDriverBackend（真实启动才验证协议/能力）
```

## 只读与安全边界

- 发现阶段只读 OS 元数据与 `EnvSnapshot`；不执行候选、不解析 wrapper 文本、不运行 `--version`、不扫描全盘、不常驻扫描、不修改系统注册/默认浏览器。
- macOS 仅查询 Launch Services + 已知应用名/浏览器关键词标准目录；Info.plist 用 CFPropertyList 只读解析。
- Windows 只用 `winreg` 读注册表字符串；命令字符串解析为绝对 executable，拒绝 shell 解释器/batch；不把参数交给 shell。
- Linux 按 Desktop Entry/Exec 语法 tokenize；拒绝 shell 字符/解释器/相对路径；沙箱 Flatpak/Snap 标记 Unsupported。
- 信任层不是权限系统：实际启动仍在 Browser 工具调用/既有 Permission Mode/Authority 下发生；发现层只决定 UI 事实、自动默认资格与提示。

## 注入与确定性测试

- `Browser::new_with_discovery(env, profile, configured, input)` 注入 `DiscoveryInput`；`browser_config::view_with_input` 同理；PATH 仍来自冻结 EnvSnapshot 临时 fixture。
- `discover_from_input` 纯计算，除验证文件元数据与 PATH 解析外不访问 OS；macOS 原生现实验收为单独 opt-in 测试 (`tests/discovery_macos.rs` 设 `LEVELER_BROWSER_DISCOVERY_ACCEPTANCE=1`)。
- 生产 `Browser::new`/`browser_config::view` 使用 `DiscoveryInput::system(env)` 实时 OS 读取；每次刷新重新查询。

## 缓存与刷新

| 事实 | 位置 | 刷新触发 | 失效 |
| --- | --- | --- | --- |
| Discovery snapshot | `Browser` 进程内 `std::sync::Mutex<Option<DiscoveryReport>>` | App turn 边界（compose 能力时）、设置打开/重新扫描、resolve 失败时刷新一次、`refresh_discovery` 显式调用 | 下次刷新覆盖；live session 不被触碰；无持久化缓存 |
| Candidate identity fingerprint | 每次 discovery 重算 | 同上 | path/version/size/mtime 变化 → 指纹变化（升级/替换失效） |
| Live browser session | `Browser::live` | 仅 navigate 显式/重建或 shutdown | 默认/发现变化不会替换 live；未安装文件消失时 live 仍可使用 |
| Protocol/capability verified | 无持久缓存（R2 才做完整能力协商/验证缓存） | 真实启动会话状态 | live 断开/关闭后失效 |

- 刷新不启动浏览器；发现快照包含 OS 安装状态，live session 是独立事实。
- PATH 来自冻结 `EnvSnapshot`：运行中新安装到标准/OS 注册位置可在下一 turn/重扫发现；向冻结 PATH 新增目录不会自动出现（可重扫文件变化但 PATH 变量本身冻结），限制已记录，不虚假承诺完全热刷新。
- 无后台轮询/常驻 watcher/新服务；turn 边界每 compose 一次，非每工具/模型调用反复扫描；设置 rescan 直接新查询一次。

## 错误/缺省

- 无显式/配置默认且无合格候选：`Unavailable("no browser selected: no supported auto-selectable candidate is available; candidates: ...")`。
- 配置/显式不可用：`<product> is configured/explicitly requested, and <reason>; candidates: supported: ...; discovered: ...`；不替换、不隐藏其他可显式产品。
- 无任何受支持候选：App `capability_availability.browser=false`，`CapabilityDisclosure.unavailable` 携带 `no drivable native browser candidate (supported: ...; discovered: ...)`；Browser pack 不注册工具。存在 live session 时 capability 保持可用。
- 默认失败但存在其他受支持候选：pack 仍暴露，默认调用返回上述结构化候选错误；模型可显式选择支持产品。