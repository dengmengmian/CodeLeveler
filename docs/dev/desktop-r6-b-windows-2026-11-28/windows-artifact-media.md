# R6-B Windows Artifact 与媒体

日期：2026-11-28  
状态：进行中

## 1. Artifact（工具完整输出）

- Runtime 记录每次 ToolCall 的完整 stdout/stderr；Desktop 通过 `query_tool_output` 按 call id 分页读取，不暴露文件路径。
- 绑定：Session + ToolCall id；另一个 Session 查询同一 id 得到 `NotSaved`，不是权限借用。
- 分页：`offset/max_bytes`、`has_more/next_offset/total_bytes`；按 UTF-8 字符边界。
- 本轮把 `tool_output_query` 的 Unix 限定解除，Windows 用 PowerShell 生成 >100 KB stdout，验证真实 stream spill、artifact 引用、分页到 20000 行、跨 Session 拒绝。
- 残余：文件替换/打开-读取竞争在 Windows 上依赖 Runtime 打开的句柄与记录；未新增 reparse 专用 artifact 测试，按现有模型记录。

## 2. 媒体

- 内容寻址（SHA-256）、去重、mime、原图读取、工具返回图片、历史引用、孤儿清扫、宽限期、读取时清扫、文件占用、对象丢失降级、配额。
- `leveler-media` 的 22 个测试在本机 Windows 运行（部分 Unix 权限断言按平台跳过）。
- 新增 Windows junction 用例：在 store 中植入指向外部目录的 junction（无需管理员权限），`load_bytes` 必须 NotFound，sweep 不跟随、不删除目标。
- `restrict_file/restrict_dir` 在 Windows 为 no-op，依赖用户 Profile ACL；见安全报告。

## 3. 待执行

```
cargo test -p leveler-media --lib -- --nocapture
cargo test -p leveler-app --test tool_output_query -- --nocapture
cargo test -p leveler-app --test image_attachment -- --nocapture
node apps/leveler-desktop/scripts/r2c-tool-output.mjs
node apps/leveler-desktop/scripts/image-input.mjs
node apps/leveler-desktop/scripts/tool-images.mjs
```

## 4. 结果

待执行后补充真实输出摘要、截图和失败记录。
