# MindSpace R5 · Local V1 Final Closure & Memory Cutover

本目录记录 R5 专项的基线、实现、契约、验证与最终 Gate。R5 只做本地 V1 工程闭环：
一致备份/恢复、Legacy Memory ↔ MindSpace 受控切换与回滚、规模/成本测量、知识/隔离/故障回归、
真实 Provider/产品面复验与本地 main 集成。**不**迁移或删除旧 Memory、**不**改变安装默认后端、
**不**重写 Organizer、**不**新增 FullAccess Shell 限制、**不** Push/Tag/Release/替换安装二进制。

入口文档：
- `baseline-and-inheritance.md` — R0–R4.1 继承与 Git 基线
- `backup-contract.md` / `backup-and-restore-validation.md` / `forget-and-restore-safety.md`
- `legacy-memory-cutover.md` / `cutover-and-rollback.md` / `backend-routing-regression.md`
- `scale-benchmark.md` / `token-and-cost-analysis.md`
- `knowledge-quality.md` / `dogfood-and-endurance.md`
- `fault-injection.md` / `security-and-permission-regression.md`
- `real-provider-acceptance.md` / `real-desktop-acceptance.md` / `real-tui-acceptance.md` / `obsidian-validation.md`
- `report.md` / `acceptance-matrix.md` / `implementation-ledger.md`
