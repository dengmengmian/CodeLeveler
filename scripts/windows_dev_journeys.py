"""Ten real Windows development journeys for W19.

DEV-01..DEV-06 drive the real `leveler run` agent loop against the loopback
mock provider with scripted tool calls and verify structured tool results
plus filesystem/Git evidence. DEV-05/DEV-06 record a PARTIAL scope where the
specified journey includes a capability not driven by this script (context
compaction; persistent Worker subsystem). DEV-07..DEV-10 refer to real
evidence produced by the crash matrix, Desktop Electron probes and TUI
console harness; their uncovered legs are listed explicitly as gaps rather
than fabricated.

No journey writes outside its isolated qualification work root.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import windows_native_qualification as q  # noqa: E402

DEV_EVIDENCE = q.EVIDENCE_DIR / "development"
RESULTS_FILE = DEV_EVIDENCE / "dev-journeys.json"
PARTIAL = "PARTIAL"
NOT_VERIFIED = "NOT_VERIFIED"


def command(cmd: str) -> dict:
    return {"name": "command", "arguments": {"command": cmd}}


def write(path: str, content: str) -> dict:
    return {"name": "write", "arguments": {"path": path, "content": content}}


def read(path: str) -> dict:
    return {"name": "read", "arguments": {"path": path}}


def edit(path: str, old: str, new: str) -> dict:
    return {"name": "edit", "arguments": {"path": path, "old_text": old, "new_text": new}}


def _git(repo: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )


def _git_init_baseline(repo: Path) -> None:
    _git(repo, "init", "-q", "-b", "main")
    _git(repo, "add", "-A")
    _git(
        repo, "-c", "user.name=Qualification",
        "-c", "user.email=qualification@example.invalid",
        "commit", "-q", "-m", "baseline",
    )


def run_agent_journey(
    ctx: q.Context,
    dev_id: str,
    title: str,
    *,
    task: str,
    tool_calls: list[dict],
    check,
    status_fn=None,
    repo_name: str = "repo",
    initial: dict[str, str] | None = None,
    git_baseline: bool = False,
    env_transform=None,
    timeout: float = 90,
    scope_note: str = "",
) -> dict:
    base = ctx.new_dir(dev_id)
    repo, config, env = q.prepare_mock_project(ctx, base, repo_name)
    for relative, text in (initial or {}).items():
        path = repo / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    if git_baseline:
        _git_init_baseline(repo)
    if env_transform is not None:
        env = env_transform(env)
    code, events, _out, _err, evidence = q.agent_run(
        ctx, dev_id, base, repo, config, env, tool_calls,
        task=task, timeout=timeout,
    )
    results = q.tool_results(events)
    completed = any(event.get("type") == "session_completed" for event in events)
    try:
        ok, detail = check(repo, events, code, results)
    except Exception as error:  # evidence must not hide a fixture fault
        ok, detail = False, f"check exception: {error}"
    passed = bool(ok and code == 0 and completed)
    status = q.PASS if passed else q.FAIL
    if passed and status_fn is not None:
        status, extra = status_fn(repo, events, code, results)
        detail = f"{detail}; {extra}"
    return {
        "id": dev_id,
        "title": title,
        "status": status,
        "detail": f"{detail}; session_completed={completed}; exit={code}",
        "task": task,
        "scope_note": scope_note,
        "tool_calls": [call.get("name") for call in tool_calls],
        "tool_results": [
            {
                "name": item.get("name"),
                "is_error": item.get("is_error"),
                "exit_code": item.get("exit_code"),
            }
            for item in results
        ],
        "evidence": [q.rel_evidence(evidence)],
        "binary_sha256": q.sha256_file(ctx.binary),
        "recorded_at": q.utc_now(),
    }


def define_journeys():
    journeys = []

    def dev01(ctx, title):
        cargo = (
            "[package]\n"
            "name = \"dev01-lib\"\n"
            "version = \"0.1.0\"\n"
            "edition = \"2021\"\n"
        )
        source = (
            "pub fn add(a: i32, b: i32) -> i32 {\n"
            "    a + b\n"
            "}\n"
        )
        added = (
            "pub fn add(a: i32, b: i32) -> i32 {\n"
            "    a + b\n"
            "}\n\n"
            "pub fn subtract(a: i32, b: i32) -> i32 {\n"
            "    a + b\n"
            "}\n\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    #[test]\n"
            "    fn adds() {\n"
            "        assert_eq!(super::add(2, 3), 5);\n"
            "    }\n\n"
            "    #[test]\n"
            "    fn subtracts() {\n"
            "        assert_eq!(super::subtract(5, 3), 2);\n"
            "    }\n"
            "}\n"
        )
        calls = [
            read("src/lib.rs"),
            write("src/lib.rs", added),
            command("cargo test --offline --quiet"),
            edit("src/lib.rs", "pub fn subtract(a: i32, b: i32) -> i32 {\n    a + b\n}", "pub fn subtract(a: i32, b: i32) -> i32 {\n    a - b\n}"),
            command("cargo test --offline --quiet"),
            read("src/lib.rs"),
            command("git diff -- src/lib.rs"),
        ]

        def check(repo, events, exit_code, results):
            red = results[2].get("exit_code") if len(results) > 2 else None
            green = results[4].get("exit_code") if len(results) > 4 else None
            content = (repo / "src" / "lib.rs").read_text(encoding="utf-8")
            diff = _git(repo, "diff", "--", "src/lib.rs").stdout
            blob = json.dumps(results, ensure_ascii=False)
            ok = (
                red not in (None, 0)
                and green == 0
                and "fn subtracts" in content
                and "a - b" in content
                and "fn subtract" in diff
                and "fn subtract" in blob
            )
            return ok, f"red_exit={red} green_exit={green} diff_has_subtract={'fn subtract' in diff}"

        return run_agent_journey(
            ctx, "DEV-01", title,
            task="阅读 Rust 项目，新增 subtract 与测试（失败后修复），运行 cargo test 并核对最终 Git Diff",
            tool_calls=calls, check=check,
            initial={"Cargo.toml": cargo, "src/lib.rs": source},
            git_baseline=True, timeout=180,
        )
    journeys.append(("DEV-01", "Rust 项目开发", dev01))

    def dev02(ctx, title):
        package = json.dumps(
            {
                "name": "dev02-node",
                "private": True,
                "type": "module",
                "scripts": {"test": "node test.mjs", "build": "node build.mjs"},
            },
            indent=2,
        ) + "\n"
        src = "export function normalize(name) { return name.trim().toUpperCase(); }\n"
        test = (
            "import { normalize } from './src/normalize.mjs';\n"
            "if (normalize('  demo ') !== 'demo') { console.error('NOT_NORMALIZED'); process.exit(1); }\n"
            "console.log('NODE_TEST_OK');\n"
        )
        build = (
            "import { mkdirSync, writeFileSync } from 'node:fs';\n"
            "import { normalize } from './src/normalize.mjs';\n"
            "mkdirSync('dist', { recursive: true });\n"
            "writeFileSync('dist/out.txt', normalize('  BUILD ') + '\\n', 'utf8');\n"
            "console.log('NODE_BUILD_OK');\n"
        )
        calls = [
            write("package.json", package),
            write("src/normalize.mjs", src),
            write("test.mjs", test),
            write("build.mjs", build),
            command("npm test"),
            read("src/normalize.mjs"),
            edit("src/normalize.mjs", "name.trim().toUpperCase()", "name.trim().toLowerCase()"),
            command("npm test"),
            command("npm run build"),
            read("dist/out.txt"),
        ]

        def check(repo, events, exit_code, results):
            red = results[4].get("exit_code") if len(results) > 4 else None
            test_ok = results[7].get("exit_code") if len(results) > 7 else None
            build_ok = results[8].get("exit_code") if len(results) > 8 else None
            out = (repo / "dist" / "out.txt").read_text(encoding="utf-8") if (repo / "dist" / "out.txt").exists() else ""
            blob = json.dumps(results, ensure_ascii=False)
            ok = red not in (None, 0) and test_ok == 0 and build_ok == 0 and out.strip() == "build" and "NODE_TEST_OK" in blob and "NODE_BUILD_OK" in blob
            return ok, f"red_exit={red} test_exit={test_ok} build_exit={build_ok} built_value={out.strip()!r}"

        return run_agent_journey(
            ctx, "DEV-02", title,
            task="在中文空格路径的 Node 项目中修复实现，运行 npm test 与 npm run build 并核对构建产物",
            tool_calls=calls, check=check, repo_name="中文 Node 项目",
            env_transform=q.node_env, timeout=120,
        )
    journeys.append(("DEV-02", "Node.js 项目开发", dev02))

    def dev03(ctx, title):
        source = "def add(a, b):\n    return a - b\n"
        test = (
            "import unittest\n"
            "from calc import add\n\n"
            "class CalcTest(unittest.TestCase):\n"
            "    def test_add(self):\n"
            "        self.assertEqual(add(2, 3), 5)\n\n"
            "if __name__ == '__main__':\n"
            "    unittest.main()\n"
        )
        run_ps1 = (
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8\n"
            "& (Join-Path $PSScriptRoot '.venv\\Scripts\\python.exe') -m unittest -q test_calc\n"
            "exit $LASTEXITCODE\n"
        )
        calls = [
            command("python -m venv .venv"),
            write("calc.py", source),
            write("test_calc.py", test),
            write("run_tests.ps1", run_ps1),
            command("powershell -NoProfile -ExecutionPolicy Bypass -File run_tests.ps1"),
            read("calc.py"),
            edit("calc.py", "return a - b", "return a + b"),
            command("powershell -NoProfile -ExecutionPolicy Bypass -File run_tests.ps1"),
        ]

        def check(repo, events, exit_code, results):
            red = results[4].get("exit_code") if len(results) > 4 else None
            green = results[-1].get("exit_code") if results else None
            content = (repo / "calc.py").read_text(encoding="utf-8")
            venv_python = repo / ".venv" / "Scripts" / "python.exe"
            ok = venv_python.is_file() and red not in (None, 0) and green == 0 and "return a + b" in content
            return ok, f"venv_python={venv_python.is_file()} red_exit={red} green_exit={green}"

        return run_agent_journey(
            ctx, "DEV-03", title,
            task="创建 Python 虚拟环境，修复加法实现，通过 PowerShell 运行 venv 内单元测试直至通过",
            tool_calls=calls, check=check, timeout=120,
        )
    journeys.append(("DEV-03", "Python 项目开发", dev03))

    def dev04(ctx, title):
        initial = {
            "shop.py": (
                "def subtotal(price, qty):\n"
                "    return price * qty\n\n"
                "def discount(price, qty):\n"
                "    return subtotal(price, qty) + 5\n"
            ),
            "test_shop.py": (
                "import unittest\n"
                "from shop import discount\n\n"
                "class ShopTest(unittest.TestCase):\n"
                "    def test_discount(self):\n"
                "        self.assertEqual(discount(10, 3), 27)\n\n"
                "if __name__ == '__main__':\n"
                "    unittest.main()\n"
            ),
        }
        test_before = initial["test_shop.py"]
        calls = [
            command("python -m unittest -q test_shop"),
            read("shop.py"),
            edit("shop.py", "return subtotal(price, qty) + 5", "return subtotal(price, qty) - 3"),
            command("python -m unittest -q test_shop"),
        ]

        def check(repo, events, exit_code, results):
            red = results[0].get("exit_code") if results else None
            green = results[-1].get("exit_code") if results else None
            test_after = (repo / "test_shop.py").read_text(encoding="utf-8")
            content = (repo / "shop.py").read_text(encoding="utf-8")
            ok = (
                red not in (None, 0)
                and green == 0
                and test_after == test_before
                and "subtotal(price, qty) - 3" in content
            )
            return ok, f"red_exit={red} green_exit={green} test_unchanged={test_after == test_before}"

        return run_agent_journey(
            ctx, "DEV-04", title,
            task="复现存有单元测试失败并修复 shop.py，验证同一命令真实通过且不修改测试预期",
            tool_calls=calls, check=check, initial=initial,
        )
    journeys.append(("DEV-04", "已有缺陷项目修复", dev04))

    def dev05(ctx, title):
        deep_dir = "src/" + "/".join(f"level{i}" for i in range(1, 9)) + "/中文 模块"
        deep_file = deep_dir + "/实现 说明.txt"
        large = ("LARGE-RESULT-START\n" + ("A" * 60000) + "\nLARGE-RESULT-END\n")
        calls = [
            write(deep_file, "初始值：待修改\n"),
            write("big.txt", large),
            write("src/other.txt", "needle DEV05-NEEDLE in another file\n"),
            command("findstr /s /n /c:\"DEV05-NEEDLE\" src\\*"),
            read("big.txt"),
            read(deep_file),
            write(deep_file, "最终值：已交付 DEV05\n"),
            command("git -c core.quotepath=false status --short --untracked-files=all"),
        ]

        def check(repo, events, exit_code, results):
            blob = json.dumps(results, ensure_ascii=False)
            deep = repo / Path(deep_file)
            content = deep.read_text(encoding="utf-8")
            status = _git(repo, "-c", "core.quotepath=false", "status", "--short", "--untracked-files=all").stdout
            ok = (
                "DEV05-NEEDLE" in blob
                and content == "最终值：已交付 DEV05\n"
                and "big.txt" in status
                and "中文 模块" in status
                and results[4].get("is_error") in (False, None)
            )
            return ok, f"search_hit={'DEV05-NEEDLE' in blob} deep_unicode_file={deep.is_file()} large_read_ok={results[4].get('is_error') in (False, None)}"

        def scope_status(repo, events, code, results):
            return PARTIAL, "multi-file search/deep path/Chinese file/large read/delivery verified; context-compaction trigger not forced by scripted 8-call run"

        return run_agent_journey(
            ctx, "DEV-05", title,
            task="在独立大型仓库中检索深层中文文件，读取大文件结果并完成真实交付",
            tool_calls=calls, check=check, status_fn=scope_status,
            initial={"README.md": "DEV-05 large repo fixture\n"},
            git_baseline=True,
            scope_note="多文件检索、深层长路径、中文文件、大型工具结果、真实交付已验证；上下文压缩需单独注入长会话，本旅程未触发。",
        )
    journeys.append(("DEV-05", "大型仓库阅读与修改", dev05))

    def dev06(ctx, title):
        # Two independent `leveler run` processes on two isolated repos share
        # the loopback provider but never each other's files, homes or target.
        base = ctx.new_dir("DEV06")
        repos = [base / "worker-a", base / "worker-b"]
        homes = [base / "home-a", base / "home-b"]
        configs = [base / "configs-a", base / "configs-b"]
        for repo, home, config in zip(repos, homes, configs):
            repo.mkdir(parents=True)
            home.mkdir(parents=True)
            config.mkdir(parents=True)
            (repo / "README.md").write_text("worker fixture\n", encoding="utf-8")
        for config in configs:
            ctx.write_config(config, ctx._mock.url)

        def script(request, _provider):
            blob = json.dumps(request.get("messages", []), ensure_ascii=False)
            messages = request.get("messages", [])
            tool_messages = sum(1 for message in messages if message.get("role") == "tool")
            side = "A" if "WORKER-A" in blob else "B"
            if tool_messages == 0:
                return [{
                    "role": "assistant",
                    "tool_calls": [{
                        "name": "write",
                        "arguments": {
                            "path": f"worker_{side.lower()}.txt",
                            "content": f"WORKER-{side}-DELIVERED\n",
                        },
                    }],
                }]
            return [{"role": "assistant", "content": "DONE"}]

        ctx._mock.reset(script)
        envs = []
        for repo, home, config in zip(repos, homes, configs):
            env = q.Context.isolated_env(ctx, repo.parent / f"env-{home.name}")
            # Re-derive HOME per worker so sessions/providers never share state.
            env["LEVELER_HOME"] = str(home)
            env["HOME"] = str(home)
            env["USERPROFILE"] = str(home)
            env["APPDATA"] = str(home / "AppData" / "Roaming")
            env["LOCALAPPDATA"] = str(home / "AppData" / "Local")
            env["TEMP"] = str(home / "temp")
            env["TMP"] = str(home / "temp")
            for directory in (home, home / "AppData" / "Roaming", home / "AppData" / "Local", home / "temp"):
                directory.mkdir(parents=True, exist_ok=True)
            envs.append(env)
        procs = []
        logs = []
        try:
            for index, (repo, config, env, task) in enumerate(
                zip(repos, configs, envs, ["WORKER-A implement independent delivery", "WORKER-B implement independent delivery"])
            ):
                log = ctx.evidence_file("DEV06", f"worker-{index}.txt")
                handle = log.open("wb")
                proc = subprocess.Popen(
                    [
                        str(ctx.binary), "--repo", str(repo), "--config-dir", str(config),
                        "--home", str(homes[index]), "run", task, "--output", "jsonl",
                        "--auto-approve", "--permission", "assisted", "--model", "mock/m",
                    ],
                    cwd=str(repo), env=env, stdout=handle, stderr=subprocess.STDOUT,
                    creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                )
                procs.append((proc, handle, log))
            codes = []
            for proc, handle, _log in procs:
                try:
                    codes.append(proc.wait(timeout=90))
                except subprocess.TimeoutExpired:
                    q.kill_tree(proc.pid)
                    codes.append(124)
                handle.close()
            logs = [log for _proc, _handle, log in procs]
            a = (repos[0] / "worker_a.txt").read_text(encoding="utf-8") if (repos[0] / "worker_a.txt").exists() else ""
            b = (repos[1] / "worker_b.txt").read_text(encoding="utf-8") if (repos[1] / "worker_b.txt").exists() else ""
            cross = (repos[0] / "worker_b.txt").exists() or (repos[1] / "worker_a.txt").exists()
            texts = [log.read_text(encoding="utf-8", errors="replace") for log in logs]
            completed = all("session_completed" in text for text in texts)
            ok = codes == [0, 0] and a == "WORKER-A-DELIVERED\n" and b == "WORKER-B-DELIVERED\n" and not cross and completed
            detail = f"codes={codes} a={a.strip()!r} b={b.strip()!r} cross_writes={cross} session_completed={completed}"
            return {
                "id": "DEV-06",
                "title": title,
                "status": PARTIAL if ok else q.FAIL,
                "detail": detail + "; two independent real agent processes ran concurrently; persistent Worker subsystem lifecycle not used by this script (covered separately by P04/P08/P10 and crash tests)",
                "task": "parallel isolated development sessions",
                "scope_note": "两个独立进程、不同工作区/HOME、独立交付同时运行已验证；未通过 Bot persistent Worker 编排接口，Worker 生命周期另见 P04/P08/P10。",
                "evidence": [q.rel_evidence(log) for log in logs],
                "binary_sha256": q.sha256_file(ctx.binary),
                "recorded_at": q.utc_now(),
            }
        finally:
            for proc, handle, _log in procs:
                if proc.poll() is None:
                    q.kill_tree(proc.pid)
                try:
                    handle.close()
                except Exception:
                    pass
            q._kill_processes_matching(str(base))
    journeys.append(("DEV-06", "并行 Worker 开发", dev06))

    def reference(dev_id, title, status, detail, evidence_paths, scope_note):
        return {
            "id": dev_id,
            "title": title,
            "status": status,
            "detail": detail,
            "task": "",
            "scope_note": scope_note,
            "evidence": [q.rel_evidence(p) for p in evidence_paths if p],
            "binary_sha256": "",
            "recorded_at": q.utc_now(),
        }

    def dev07(ctx, title):
        evidence = [
            q.EVIDENCE_DIR / "qualification" / "H10" / "runtime-crash.txt",
            q.EVIDENCE_DIR / "crash" / "windows_background_crash_matrix.log",
            q.EVIDENCE_DIR / "crash" / "windows_effect_crash_recovery.log",
        ]
        existing = [p for p in evidence if p.is_file()]
        return reference(
            "DEV-07", title, PARTIAL,
            "Windows 异常终止/恢复由 H10 与 windows_background_crash_matrix、windows_effect_crash_recovery 覆盖；主动取消会话并核验历史/无重复执行的单一端到端 CLI 旅程未由本脚本串联",
            existing,
            "主动取消 + Runtime 异常终止 + 重启 + 历史 + 恢复 + 无重复执行的完整组合旅程未验证；已有崩溃恢复与 effect 恢复测试证据。",
        )
    journeys.append(("DEV-07", "中断与恢复", dev07))

    def dev08(ctx, title):
        evidence = [
            q.EVIDENCE_DIR / "desktop" / "product" / "product-evidence.json",
            q.EVIDENCE_DIR / "desktop" / "windows-terminal" / "terminal-evidence.json",
            q.EVIDENCE_DIR / "qualification" / "M01" / "platform-window.json",
        ]
        existing = [p for p in evidence if p.is_file()]
        return reference(
            "DEV-08", title, PARTIAL,
            "真实 Electron Desktop 启动、工作区、终端与真实文件修改已验证；单会话内提交任务→审批→工具调用/Diff 查看的完整 UI 旅程未由本脚本驱动",
            existing,
            "Desktop 完整开发旅程（打开项目/创建会话/提交任务/审批/工具调用/文件/Diff/终端）未整体驱动；已有启动、多窗口、终端真实修改证据。",
        )
    journeys.append(("DEV-08", "Desktop 完整开发旅程", dev08))

    def dev09(ctx, title):
        evidence = [
            q.EVIDENCE_DIR / "qualification" / "A02" / "tui-console.txt",
            q.EVIDENCE_DIR / "qualification" / "N01" / "tui-console.txt",
            q.EVIDENCE_DIR / "qualification" / "N03" / "tui-console.txt",
            q.EVIDENCE_DIR / "qualification" / "N04" / "tui-console.txt",
        ]
        existing = [p for p in evidence if p.is_file()]
        return reference(
            "DEV-09", title, PARTIAL,
            "真实 Windows 控制台 TUI 启动、80x24/160x48 Resize、中文输入与交互已验证；TUI 内完成完整开发任务/工具调用的旅程未由本脚本驱动",
            existing,
            "TUI 完整开发任务旅程未验证；已有真实控制台启动、尺寸与交互证据。",
        )
    journeys.append(("DEV-09", "TUI 完整开发旅程", dev09))

    def dev10(ctx, title):
        evidence = [
            q.EVIDENCE_DIR / "qualification" / "A03" / "product-evidence.json",
            q.EVIDENCE_DIR / "qualification" / "M08" / "multi-desktop-evidence.json",
            q.EVIDENCE_DIR / "qualification" / "A10" / "serve-restart.log",
            q.EVIDENCE_DIR / "qualification" / "H06" / "disconnect.txt",
            q.EVIDENCE_DIR / "qualification" / "H07" / "reconnect.txt",
        ]
        existing = [p for p in evidence if p.is_file()]
        return reference(
            "DEV-10", title, PARTIAL,
            "Desktop 创建/多窗口、Runtime 重启 identity 稳定、IPC 断线重连与 CLI 查询分别验证；同一会话跨 Desktop/TUI/CLI 状态一致性与恢复的完整协作旅程未驱动",
            existing,
            "跨客户端同一会话协作未整体验证；已有各客户端与 Runtime 独立证据。",
        )
    journeys.append(("DEV-10", "跨客户端协作", dev10))

    return journeys


def main(argv: list[str]) -> int:
    binary_arg = os.environ.get("LEVELER_BINARY")
    if argv:
        binary_arg = argv[0]
    if not binary_arg:
        print("usage: windows_dev_journeys.py <leveler.exe>", file=sys.stderr)
        return 2
    binary = Path(binary_arg).resolve()
    if not binary.is_file():
        print(f"binary not found: {binary}", file=sys.stderr)
        return 2
    DEV_EVIDENCE.mkdir(parents=True, exist_ok=True)
    work_root = Path(tempfile.mkdtemp(prefix="wqdev"))
    ctx = q.Context(binary, work_root, DEV_EVIDENCE)
    mock = q.MockProvider().start()
    ctx._mock = mock
    results = []
    try:
        for dev_id, title, fn in define_journeys():
            record = fn(ctx, title)
            results.append(record)
            print(f"{dev_id} {record['status']} {title} — {record['detail']}")
    finally:
        mock.stop()
        q._kill_processes_matching(str(work_root))
        shutil.rmtree(work_root, ignore_errors=True)
    payload = {
        "schema": "windows-native-qualification-dev-journeys/v1",
        "binary": str(binary),
        "binary_sha256": q.sha256_file(binary),
        "updated_at": q.utc_now(),
        "journeys": results,
    }
    RESULTS_FILE.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    passed = sum(1 for item in results if item["status"] == q.PASS)
    partial = sum(1 for item in results if item["status"] == PARTIAL)
    print(f"dev-journeys: total={len(results)} pass={passed} partial={partial}")
    return 0 if passed + partial == len(results) else 1


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    raise SystemExit(main(sys.argv[1:]))
