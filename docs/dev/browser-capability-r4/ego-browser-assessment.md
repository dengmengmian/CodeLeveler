# ego lite 边界评估（保持 Skill 独立）

| 项 | 结果 |
| --- | --- |
| 产品现状 | ego lite 0.6.5.39 通过 LaunchServices 被发现为 `ego-lite:308861ac`，预置 `Unsupported`，reason = `ego-browser is used through its Skill; native external CDP is not supported`，`auto_eligible=false`，`trust=registered`，签名 valid，publisher `JGQLC6YQYJ` |
| 显式 `browser test ego-lite:308861ac` | 最终候选：rc=1，返回 `[not_found] browser backend unavailable: … not usable: ego-browser is used through its Skill; native external CDP is not supported`；无浏览器启动，用户既有 ego 进程行数 4→4 不变（`evidence/browser/boundaries.json`） |
| 产品枚举/后端 | 未新增 `BrowserProduct::Ego` 或专用 Backend；`BrowserProduct` 仍 Chrome/Edge/Chromium/Safari；ego 走通用候选/手动覆盖实验路径，不自动选择 |
| Skill 独立 | `ego-browser` Skill 保持独立；CUA/ego 不被本产品接管或改写；未读取用户 ego Profile/Cookie/登录实例；未修改 ego 配置 |
| 真实执行 | 不做 ego 原生接入验收；端到端业务不使用 ego；不把 Skill 的行为冒充原生 Browser |
| 结论 | 维持 **UNSUPPORTED（预置边界）**；ego 不属于 R4 macOS 核心闭合要求；如需 CUA/ego 专项由独立能力/Skill 负责 |
