# Architecture Validation (R1)

## 1. 结论

`ARCHITECTURE_GATE = PASS`

- 新 crate `leveler-mindspace` 位置：`capabilities/leveler-mindspace`，已加入 workspace 与 `.leveler/architecture-boundaries.json` 的 `package_paths`。
- 依赖白名单：`leveler-mindspace.allowed_internal = ["leveler-memory"]`（实际 Cargo 依赖只包含 `leveler-memory` 一个内部 crate，无 `leveler-core`/产品/Domain 依赖）。
- 新增 `forbidden_reach` 规则 `runtime-domain-no-mindspace`：所有 `runtime/*` 与 `domains/coding/*` crate 禁止到达 `leveler-mindspace`。
- `./dev arch` 输出：`arch: PASS`，`packages: 50`，`rules: 64`，`ratchet entries: 0`（`evidence/final-dev-arch.log`）。

## 2. 依赖方向证据

```text
leveler-mindspace
  └─ leveler-memory（共享 coordination / path_safety / CJK 分词 / FTS helpers / chunker / sqlite_journal）
leveler-cli
  └─ leveler-mindspace（仅显式 `leveler mindspace` 诊断命令）
Runtime / Coding Domain
  └─ 不依赖 leveler-mindspace（由 forbidden_reach 规则强制）
```

- `leveler-memory` 不依赖 `leveler-mindspace`（未修改其 Cargo.toml 内部依赖，保持 `allowed_internal: []`）。
- `runtime/*`、`domains/coding/*` 的生产依赖闭包不包含 `leveler-mindspace`；由 `./dev arch` 的 64 条规则实测通过。
- 未修改任何 `runtime/*` 或 `domains/coding/*` 源码；仅 `leveler-cli`（产品 Host）与 `leveler-memory`（只抽取/retire 原语）变化。
- 产品文件与 trust/naming 门禁未变；未新增依赖树中的外部包（`Cargo.lock` 仅新增本地 `leveler-mindspace` 包与其已存在的依赖引用：getrandom 0.2/rustix 1.1/serde_yaml_ng/tempfile 等已在锁中）。
- `leveler-mindspace` 生产依赖：`blake3 chrono dunce getrandom leveler-memory libc rusqlite rustix serde serde_json serde_yaml thiserror tracing tempfile`；无网络/模型/UI/领域依赖。

## 3. 文档同步

- `docs/ARCHITECTURE.zh-CN.md` 与 `docs/ARCHITECTURE.md` 的目录归属 `capabilities/` 已加入 `mindspace`，并说明其可选能力职责、仅依赖 `leveler-memory`、Runtime/Coding Domain 不依赖、默认关闭与显式初始化。

## 4. 未验证

- Windows/Linux 的 `./dev arch` 未在本机运行（仅 macOS）。
- `./dev arch` 只验证 Cargo 生产/feature/资产/符号边界，不代表运行时跨平台或真实外部宿主行为。
