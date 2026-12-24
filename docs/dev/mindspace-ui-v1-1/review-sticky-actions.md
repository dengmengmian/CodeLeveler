# 长 Diff 审核操作固定

## 问题（修改前）

- `renderProposalDetail()` 把标题、技术信息、Diff、证据、历史与 `.ms-action-row` 顺序放入 `.ms-review-main` 单一滚动容器；长 Diff 时审核动作位于全部内容之后。修改前真实 Electron 实测（1280×800、240 行长内容提案）：`ms-review-main` `clientHeight=578 / scrollHeight=7015`，批准按钮 `top=7031`，完全在视口之外（`evidence/before/review-long-diff-before-light-1280.png`）。
- 必须修复的是**操作可达性**，不得截短真实 Diff、不得合并 Approve/Commit 状态机、不得破坏已有的轮询滚动保护（V1 修复 `f9ceefd4`）。

## 实现（`review-view.mjs` + `styles.css`）

- 内容与操作分离：
  - `.ms-review-detail` 改为纵向 flex 容器，主体内容包裹在 `.ms-review-detail-body`；
  - `.ms-action-row.ms-review-actions` 作为最后一个子项，`position: sticky; bottom: 0` 固定在 `.ms-review-main` 滚动视口底部，带全宽分隔线、不透明背景与与主区一致的左右内边距（CSS 变量 `--ms-review-pad-x`，1320px 以下自适应为 28px）。保留 `.ms-review-main` 作为滚动容器，兼容既有滚动位置与回归脚本。
- 状态动作保持不变，仅调整呈现顺序并加入 `data-action`：
  - pending：`打开目标笔记`（如有）、`拒绝`、`暂缓`、`批准`；
  - approved：`打开目标笔记`、`提交应用`；
  - deferred：`打开目标笔记`、`拒绝`、`恢复`；
  - conflicted：`打开目标笔记`、`拒绝`（确认对话框）、`保留人工版本`、`重新评估`（确认对话框）；
  - applied：仅显示「已应用」文本（不再显示可重复批准/提交主操作）；
  - 待处理事项详情同样使用底部固定动作栏（暂缓/忽略/重新打开/重新评估/关闭）。
- 所有按钮继续基于 `busy = Boolean(ws.state.action)` 禁用；点击立即进入 `sendAction` 单飞态，防重复提交；外部变化/过期在 Runtime 侧以 CAS/冲突返回，前端不做乐观成功。
- 轮询：沿用 `f9ceefd4` 的未变化不重绘逻辑（`refreshProposals` 对比 total+items，未变化 return），不会把 `.ms-review-main` 滚动位置重置。
- 长 Diff 不截断前端内容：后端正式上限（600 行/大于 LCS 门限的 200 行采样）以 `.ms-diff-truncated` 明确标注，并在「提案候选版本」详情中保留完整候选内容全文（≤256 KiB 正式预览上限）。

## 真实验收（`scripts/mindspace-ui-v1-1.mjs`）

| 检查 | 结果 |
| --- | --- |
| 50 行提案：pending → 暂缓 → 恢复 → 批准 → 提交应用；各状态按钮集合正确，已应用无重复操作；提交经 Authority 落地 | PASS |
| 300 行提案：Diff 315+ 行完整可滚动；顶部/中部/底部操作栏可见；滚到底 `bodyBottom <= footerTop` 无遮挡；滚动前后 footer top 差值 ≤1px | PASS |
| 1000 行提案：Diff 明确 `diff too large...1015 added lines omitted` + 截断横幅 `.ms-diff-truncated`；底部操作可见；展开「提案候选版本」可读取首尾完整内容（含最后一行） | PASS |
| 轮询跨 5.4s 保留 `scrollTop` 与当前详情 | PASS |
| 键盘 Tab 依次到达全部启用动作按钮 | PASS |
| 1600×1000 / 1280×800 / 960×600 × 浅/深色：底部按钮均在视口内、无横向溢出、操作栏在视口内 | PASS（`review_sticky_actions_*`、`review_responsive_960_no_overflow`） |
| 冲突：外部修改目标后提交 → 显示冲突与「重新评估/保留人工版本」，Vault 保持外部版本、不写入未生效提案内容 | PASS |
| 原 V1 视觉回归 `visual_review_actions_reachable_in_viewport`（跨轮询）与 UX closure 审核状态全流程 | PASS |
