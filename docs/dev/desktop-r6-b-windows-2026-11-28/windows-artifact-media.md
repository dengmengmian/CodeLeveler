# R6-B Windows Artifact 与媒体

日期：2026-11-28  
结果：**PASS**（Artifact/媒体自动化 + GUI）

## Artifact

- Windows 上解除 `tool_output_query` 的 Unix 限定：PowerShell 产生 >100 KB stdout，真实 stream spill。
- Rust：**1 test passed**；分页到 20,000 行，首行 `1`、末行 `20000`，跨 Session 查询 `NotSaved`。
- GUI：`r2c-tool-output` **PASS**，`evidence/desktop-artifact/r2c-tool-output-evidence.json`：
  - 模型预览 1,466 bytes，完整记录 25,074 bytes，引用 `stdout · 165.0 KB`；
  - 展开 30,002 行，尾部 `BIG_TAIL_MARKER`；
  - 失败命令真实退出码 7。

## 媒体

- `cargo test -p leveler-media --lib`：**21 passed**。
- 新增 Windows junction 用例：store 内植入指向外部目录的 junction（`mklink /J`，标准用户可创建）；`load_bytes` 返回 `NotFound`，sweep 不跟随、不删除目标。
- 工具返回图片：`tool-images` **PASS**（4×3/3×4 工具图，lightbox 原尺寸，缺失对象显示“图片不可用”）。
- 用户图片：选择器进入的图片在工具卡/历史中显示真实尺寸（6×4），`data-sha256` 存在；两图历史诊断显示 `image_refs=2` 与 2 张缩略图。
- 剪贴板图片粘贴：**NOT VERIFIED**（Electron 44 在本机 `clipboard.write/read` 不暴露图片类型；`image-input` 的选择器/多模态路径已验证，见功能矩阵 W21）。
- `restrict_file/restrict_dir` 在 Windows 仍为 no-op，依赖 Profile ACL；见安全报告。
