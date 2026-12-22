# R1-B Desktop 真实界面验收

## 运行方式

- 脚本：`products/codeleveler/desktop/scripts/r1b-browser-discovery.mjs`（`npm run test:browser-discovery`）。
- 真实 Electron 44.5.1 + Playwright `_electron`，加载本 worktree 的 Desktop 源码；真实 DesktopBridge → 候选 release `leveler desktop-bridge`；隔离 `LEVELER_HOME`（test-only SSE provider），`PATH=/usr/bin:/bin:/usr/sbin:/sbin`（无 PATH wrapper），无 `[browser]`；真实 macOS Launch Services 发现。
- 结果：PASS（最终候选 commit `0af443ad` release 二进制），日志 `evidence/desktop-validation.txt`，截图 `evidence/desktop-browser-discovery.png` 与 `desktop-browser-discovery-empty.png`。

## 验证项

| 检查 | 结果 |
| --- | --- |
| 真实加载/渲染设置页 | PASS：Agent 与技能 → Agent 浏览器 → 发现的浏览器 |
| 候选列表 | PASS：5 个真实候选（2×Google Chrome for Testing、Safari、ego lite、Firefox）；LaunchServices 来源/版本/状态显示正确 |
| 默认项与有效文案 | PASS：`自动（当前：Google Chrome for Testing）`；系统默认 Safari 标「系统默认」但 Safari 仍非自动选择 |
| 真实状态 | PASS：CFT「已发现 · 待首次启动验证」；Safari Remote Automation caveat；ego lite/Firefox「当前原生不支持」+原因；PATH 无 wrapper 时未注入假候选 |
| 非浏览器过滤 | PASS：iTerm/Downie/ima.copilot/cmux/DoubaoWork 不出现在列表 |
| 重新扫描 | PASS：点击/键盘 Enter 触发新 `browser_settings` 扫描，无需重启；列表保持真实候选；期间 Chrome/safarifdriver 进程数不变 |
| 不可用原因 | PASS：Safari caveat、ego lite Skill 原因、Firefox 协议不支持原因可见；失效/无效原因由 deterministic tests 覆盖（当前主机无真实 wrapper 显示于该视图） |
| 保存配置/重启提示 | PASS：选择 Google Chrome 保存 → config.toml 写入 `[browser] default="chrome"` + 重启提示；关闭重开设置仍显示 Google Chrome；切回自动保存移除 `[browser]` |
| 长名称/长路径/重复候选 | PASS：长产品名/两条同名 CFT 不同路径；路径默认折叠在 `<details>` 技术信息中，展开后换行；无重复合并错误 |
| Resize/overflow | PASS：640×720 窄窗口时 document/settings-content/dialog 横向溢出均为 0 |
| 键盘/Focus | PASS：rescan 按钮可聚焦（activeElement aria-label 校验）并 Enter 执行；select/menu 通过既有键盘可操作组件 |
| Loading/Error | Loading/Error/retry 结构保留（既有状态分支）；真实重扫触发 loading 状态再回 ready |
| 空态 | PASS（UI 分支）：在真实 Electron 中替换 IPC 为显式空 payload 后渲染 `没有发现浏览器候选...`；真实主机始终有候选，未冒充无浏览器真机 |
| i18n | 新文案使用现有 Desktop 中文内联风格（项目 Desktop 设置无独立集中 i18n 表），无英文泄漏；技术来源映射为中文 |
| 无关浏览器进程 | PASS：测试前后/扫描期间 Chrome/safarifdriver 进程数不增加（0） |
| 截图 | 已保留脱敏截图（路径技术细节默认折叠；不包含配置/凭据/真实页面内容） |

## 未覆盖

- 真实空 OS 环境（无任何候选）无法在本机产生；空态仅验证渲染分支，bridge 真实空 discovery 的返回在 `browser_config` 单元测试与 selection 测试中覆盖。
- Desktop 其他设置页未改动，仅运行既有真实界面脚手架，未做全量 Desktop suite。