# R2 身份信任模型与权限边界

## 信任分层（不是权限）

1. **候选资格**：静态可执行有效、Metadata/预设识别为浏览器、来源可信输入。
2. **自动选择资格 (`auto_eligible`)**：仅 Registered/StandardInstall 且来源受信，并且身份合格，且非 Safari。
   - 已知产品预设：签名 Invalid 拒绝；Unsigned 拒绝（生产平台读取结果）；Ad-hoc 仅允许 `for-testing`/Chromium 预设（CFT 真实 ad-hoc 通过）；Valid 且预设声明的 Team ID 必须匹配（Chrome `EQHXZ8M8AV`、Edge `UBF8T346G9`；不匹配 signer 拒绝）；确定性 metadata 输入缺省 Unknown 保持 R1 测试兼容。
   - 未枚举 Chromium 候选：必须有真实 `SignatureState::Valid` 发布者签名；Ad-hoc/Unsigned/Invalid/Unknown 不自动选择。
   - Linux：系统路径（`/usr/bin`,`/usr/lib`,`/opt`,`/snap`,`/var/lib/flatpak/app` 等）+ root 所有 + 非组/其他可写 → Valid；用户可写 → Unsigned。
   - Windows：当前仅做来源/路径保守判断（Program Files 返回 Unknown，不伪造签名）；Authenticode 发布者校验未实现，Windows 实机验证 DEFERRED。
3. **显式/配置选择**：模型可引用 Host 当前候选 ID（不是路径/命令/参数/Profile/端口）；PATH 未验证候选只能显式/配置使用；手动配置候选只能配置/显式或设置为默认，不自动选择。显式允许不等于授权，仍受既有 Permission Mode/Authority 与工具 NetworkScope 约束。
4. **协议验证**：真实隔离 Profile 启动+握手+探测后才产生 Verified/Partial 事实；验证不改变授权范围、不缓存执行权。
5. **实时执行**：每次工具调用由现有 Permission/Auth 决定；`with_call_authority(full)` 仅调用期有效。

## 不做的事

- 不执行全部发现候选；macOS 签名通过 Security.framework 只读解析。
- 不凭显示名/厂商字符串/模型声明证明可信；不因 URL Handler 注册自动信任 PATH 文件。
- 不读取用户真实 Profile/Cookies/密码；所有启动使用 CodeLeveler 隔离 Profile（测试连接为临时 Profile 并清理）。
- 不连接外部已有调试服务/用户登录态浏览器；不永久信任被替换程序（指纹变化失效）。
- 不建立 Browser 第二审批系统；Full/Auto/Restricted 契约沿用 R1 回归测试与工具门禁。
