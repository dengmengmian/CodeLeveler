"""W20 Windows performance and resource sampling.

Measures CLI cold start, runtime cold start/stop, TUI console startup, Desktop
(Electron) cold start, session restore, file read/write, search, shell,
PowerShell, Git command latency and CLI->Runtime IPC status latency in
isolated homes/workspaces against a loopback provider. Also samples Windows
process resources and a 10 second idle window. Categories that cannot be
driven deterministically without the Browser/Computer-Use/MCP/UI harnesses are
recorded as NOT_MEASURED with the reason.
"""

from __future__ import annotations

import json
import math
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import windows_native_qualification as q  # noqa: E402

PERF_DIR = q.EVIDENCE_DIR / "performance"
RESULTS_FILE = PERF_DIR / "performance.json"


def percentile(values: list[float], pct: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    rank = max(1, math.ceil(pct / 100.0 * len(ordered)))
    return round(ordered[min(rank - 1, len(ordered) - 1)], 3)


def summarize(name: str, durations: list[float], failures: int, timeouts: int, *, unit: str = "ms", note: str = "") -> dict:
    return {
        "category": name,
        "unit": unit,
        "samples": len(durations),
        "failures": failures,
        "timeouts": timeouts,
        "failure_ratio": round(failures / max(1, len(durations) + failures + timeouts), 4),
        "timeout_ratio": round(timeouts / max(1, len(durations) + failures + timeouts), 4),
        "p50": percentile(durations, 50),
        "p95": percentile(durations, 95),
        "p99": percentile(durations, 99),
        "max": round(max(durations), 3) if durations else None,
        "min": round(min(durations), 3) if durations else None,
        "mean": round(statistics.fmean(durations), 3) if durations else None,
        "note": note,
    }


def not_measured(name: str, reason: str) -> dict:
    return {
        "category": name,
        "unit": None,
        "samples": 0,
        "failures": 0,
        "timeouts": 0,
        "failure_ratio": None,
        "timeout_ratio": None,
        "p50": None,
        "p95": None,
        "p99": None,
        "max": None,
        "min": None,
        "mean": None,
        "note": f"NOT_MEASURED: {reason}",
    }


def measure_cli(ctx: q.Context, base: Path, env: dict[str, str], samples: int = 25) -> dict:
    durations, failures, timeouts = [], 0, 0
    for _ in range(samples):
        started = time.perf_counter()
        try:
            code, _out, _err = ctx.run(["--version"], cwd=base, env=env, timeout=20)
        except Exception:
            code = 124
            timeouts += 1
        elapsed = (time.perf_counter() - started) * 1000
        if code == 0:
            durations.append(elapsed)
        else:
            failures += 1
    return summarize("cli_cold_start", durations, failures, timeouts, note="leveler --version process end-to-end")


def measure_runtime_cold_start(ctx: q.Context, base: Path, repo: Path, config: Path, env: dict[str, str], samples: int = 20) -> dict:
    durations, failures, timeouts = [], 0, 0
    common = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    for index in range(samples):
        ready = base / f"ready-perf-{index}.json"
        ready.unlink(missing_ok=True)
        started = time.perf_counter()
        proc = subprocess.Popen(
            [str(ctx.binary), "serve", *common, "--ready-json", str(ready)],
            cwd=str(base), env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        ok = q.wait_for_path(ready, 25)
        elapsed = (time.perf_counter() - started) * 1000
        stop_code = None
        if ok and proc.poll() is None:
            stop_code, _out, _err = ctx.run(["runtime", "stop", *common], cwd=base, env=env, timeout=25)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            timeouts += 1
            q.kill_tree(proc.pid)
            try:
                proc.wait(timeout=10)
            except Exception:
                pass
        if ok and stop_code == 0:
            durations.append(elapsed)
        else:
            failures += 1
    return summarize("runtime_cold_start", durations, failures, timeouts, note="spawn leveler serve -> ready-json; includes graceful runtime stop between samples")


def measure_agent_ops(ctx: q.Context, samples: int = 20) -> list[dict]:
    base = ctx.new_dir("perf-agent")
    repo, config, env = q.prepare_mock_project(ctx, base)
    (repo / "readme.txt").write_text("needle WQ-PERF in readme\n", encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=False, capture_output=True)
    results = []
    operations = [
        ("file_read", lambda i: [{"name": "read", "arguments": {"path": "readme.txt"}}]),
        ("file_write", lambda i: [{"name": "write", "arguments": {"path": f"perf-write-{i}.txt", "content": "perf\n"}}]),
        ("search", lambda i: [{"name": "command", "arguments": {"command": "findstr /n \"WQ-PERF\" readme.txt"}}]),
        ("shell_start", lambda i: [{"name": "command", "arguments": {"command": "echo SHELL-PERF-OK"}}]),
        ("powershell_start", lambda i: [{"name": "command", "arguments": {"command": "powershell -NoProfile -Command \"Write-Output PS-PERF-OK\""}}]),
        ("git_operation", lambda i: [{"name": "command", "arguments": {"command": "git status --short"}}]),
    ]
    for name, factory in operations:
        durations, failures, timeouts = [], 0, 0
        for index in range(samples):
            started = time.perf_counter()
            code, events, _out, err, _evidence = q.agent_run(
                ctx, f"perf-{name}", base, repo, config, env, factory(index),
                task=f"performance sample {name}", timeout=60,
            )
            elapsed = (time.perf_counter() - started) * 1000
            completed = any(event.get("type") == "session_completed" for event in events)
            if code == 0 and completed:
                durations.append(elapsed)
            elif code == 124 or "timeout" in err.lower():
                timeouts += 1
                failures += 1
            else:
                failures += 1
        results.append(summarize(
            name, durations, failures, timeouts,
            note="leveler run (isolated new session) with one scripted tool call; includes CLI+Runtime+tool roundtrip",
        ))
    return results


def measure_session_restore(ctx: q.Context, samples: int = 25) -> dict:
    base = ctx.new_dir("perf-session")
    repo, config, env = q.prepare_mock_project(ctx, base)
    code, events, _out, _err, _evidence = q.agent_run(
        ctx, "perf-session-seed", base, repo, config, env, [],
        task="seed a completed session for restore timing", timeout=60,
    )
    sid = None
    for event in events:
        if event.get("session_id"):
            sid = event["session_id"]
            break
    if code != 0 or not sid:
        return summarize("session_restore", [], 1, 0, note="seed session failed")
    durations, failures, timeouts = [], 0, 0
    for _ in range(samples):
        started = time.perf_counter()
        c, out, _err = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "sessions", "show", sid, "--json"],
            cwd=base, env=env, timeout=25,
        )
        elapsed = (time.perf_counter() - started) * 1000
        try:
            parsed = json.loads(out)
        except ValueError:
            parsed = {}
        if c == 0 and parsed.get("id") == sid:
            durations.append(elapsed)
        else:
            failures += 1
    return summarize("session_restore", durations, failures, timeouts, note="leveler sessions show <id> --json (CLI + SQLite read)")


def measure_ipc(ctx: q.Context, samples: int = 25) -> dict:
    base = ctx.new_dir("perf-ipc")
    repo, config, env = q.prepare_mock_project(ctx, base)
    ready = base / "ready.json"
    common = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    proc = subprocess.Popen(
        [str(ctx.binary), "serve", *common, "--ready-json", str(ready)],
        cwd=str(base), env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    durations, failures, timeouts = [], 0, 0
    try:
        if not q.wait_for_path(ready, 25):
            return summarize("ipc_latency", [], 1, 0, note="serve failed to become ready")
        for _ in range(samples):
            started = time.perf_counter()
            code, _out, _err = ctx.run(["runtime", "status", *common], cwd=base, env=env, timeout=20)
            elapsed = (time.perf_counter() - started) * 1000
            if code == 0:
                durations.append(elapsed)
            else:
                failures += 1
        ctx.run(["runtime", "stop", *common], cwd=base, env=env, timeout=20)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            q.kill_tree(proc.pid)
    finally:
        if proc.poll() is None:
            q.kill_tree(proc.pid)
    return summarize("ipc_latency", durations, failures, timeouts, note="leveler runtime status against a running serve (CLI startup + local IPC roundtrip)")


def measure_tui(ctx: q.Context, base: Path, repo: Path, config: Path, env: dict[str, str], samples: int = 20) -> dict:
    durations, failures, timeouts = [], 0, 0
    q._ensure_home_config(env)
    for index in range(samples):
        started = time.perf_counter()
        result = q.run_console_harness(
            ctx, "perf-tui", base=base, env=env,
            child_args=q._tui_args(repo, config, base),
            script_lines=["waitfor CodeLeveler 25000", "sleep 100", "snap start", "key ctrl-c", "sleep 200", "key ctrl-c"],
            timeout=45,
        )
        elapsed = (time.perf_counter() - started) * 1000
        if result["rc"] == 0 and result["exit_code"] == 0 and "CodeLeveler" in result["snap"]("start"):
            durations.append(elapsed)
        elif result["rc"] == 124:
            timeouts += 1
            failures += 1
        else:
            failures += 1
    return summarize(
        "tui_startup", durations, failures, timeouts,
        note="real Windows console harness spawn -> TUI screen contains CodeLeveler -> ctrl-c exit (includes harness attach/snapshot overhead)",
    )


def measure_desktop_cold_start(ctx: q.Context, samples: int = 20) -> dict:
    node = q.NODE_EXE
    if not node.is_file():
        return not_measured("desktop_cold_start", f"portable Node.js missing at {node}")
    base = ctx.new_dir("perf-desktop")
    env = q._desktop_env(ctx, base)
    out_dir = PERF_DIR / "desktop"
    shutil.rmtree(out_dir, ignore_errors=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    env["LEVELER_ACCEPTANCE_OUTPUT"] = str(out_dir)
    env["LEVELER_PERF_SAMPLES"] = str(samples)
    command = [str(node), str(q.DESKTOP_DIR / "scripts" / "windows-desktop-perf.mjs")]
    log = PERF_DIR / "desktop-cold-start.log"
    try:
        completed = subprocess.run(
            command, cwd=str(q.DESKTOP_DIR), env=env,
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600,
        )
        code, stdout, stderr = completed.returncode, completed.stdout, completed.stderr
    except subprocess.TimeoutExpired as error:
        code = 124
        stdout = (error.stdout or "").decode("utf-8", "replace") if isinstance(error.stdout, bytes) else (error.stdout or "")
        stderr = "timeout"
    finally:
        q._kill_processes_matching(str(base))
    log.write_text(f"$ {' '.join(command)}\nexit_code: {code}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}", encoding="utf-8")
    evidence = out_dir / "desktop-cold-start.json"
    if not evidence.is_file():
        return summarize("desktop_cold_start", [], 1, 1 if code == 124 else 0, note=f"probe failed exit={code}")
    data = json.loads(evidence.read_text(encoding="utf-8"))
    durations = [float(v) for v in data.get("samples_ms", [])]
    failures = int(data.get("failures", 0))
    return summarize(
        "desktop_cold_start", durations, failures, 0,
        note="real Electron launch -> window.desktop ready -> runtime connectionStatus connected; per-launch isolated profile",
    )


def sample_process_tree(pid: int) -> dict | None:
    script = (
        f"$p = Get-Process -Id {pid} -ErrorAction SilentlyContinue; "
        "if ($null -eq $p) { 'null'; exit 0 }; "
        "$c = Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq " + str(pid) + " } | Measure-Object | Select-Object -ExpandProperty Count; "
        "@{pid=$p.Id; cpu_seconds=[math]::Round($p.CPU,3); working_set=$p.WorkingSet64; private_bytes=$p.PrivateMemorySize64; "
        "handle_count=$p.HandleCount; thread_count=$p.Threads.Count; child_processes=[int]$c} | ConvertTo-Json -Compress"
    )
    out = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True, timeout=20).stdout.strip()
    if not out or out == "null":
        return None
    try:
        return json.loads(out)
    except ValueError:
        return None


def measure_resources_and_idle(ctx: q.Context) -> tuple[dict, dict]:
    base = ctx.new_dir("perf-idle")
    repo, config, env = q.prepare_mock_project(ctx, base)
    ready = base / "ready.json"
    common = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    proc = subprocess.Popen(
        [str(ctx.binary), "serve", *common, "--ready-json", str(ready)],
        cwd=str(base), env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    samples = []
    pipes = []
    try:
        if not q.wait_for_path(ready, 25):
            return {"error": "serve did not become ready"}, {"samples": [], "error": "serve did not become ready"}
        info = json.loads(ready.read_text(encoding="utf-8-sig"))
        pid = int(info.get("pid") or proc.pid)
        pipe_out = subprocess.run(
            ["powershell", "-NoProfile", "-Command",
             "Get-ChildItem \\\\.\\pipe\\ | Where-Object { $_.Name -match 'leveler' } | Select-Object -ExpandProperty Name"],
            capture_output=True, text=True, timeout=20,
        ).stdout
        pipes = [line.strip() for line in pipe_out.splitlines() if line.strip()]
        for index in range(10):
            metric = sample_process_tree(pid)
            if metric:
                metric["second"] = index
                samples.append(metric)
            if index < 9:
                time.sleep(1.0)
        ctx.run(["runtime", "stop", *common], cwd=base, env=env, timeout=20)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            q.kill_tree(proc.pid)
    finally:
        if proc.poll() is None:
            q.kill_tree(proc.pid)
    resources = {
        "sample_count": len(samples),
        "samples": samples,
        "named_pipes_matching_leveler": pipes,
        "note": "levels sampled for the isolated serve process once per second; child_processes counts direct children only",
    }
    def span(key):
        values = [s[key] for s in samples if isinstance(s.get(key), (int, float))]
        return {"min": min(values), "max": max(values)} if values else None
    idle = {
        "duration_seconds": 9,
        "samples": len(samples),
        "working_set": span("working_set"),
        "private_bytes": span("private_bytes"),
        "handle_count": span("handle_count"),
        "thread_count": span("thread_count"),
        "child_processes": span("child_processes"),
        "cpu_seconds": span("cpu_seconds"),
        "note": "10s idle window; no agent turns ran; 30-minute idle soak is DEFERRED_BY_USER per task specification",
    }
    return resources, idle


def main(argv: list[str]) -> int:
    binary_arg = argv[0] if argv else os.environ.get("LEVELER_BINARY")
    if not binary_arg:
        print("usage: windows_performance.py <leveler.exe>", file=sys.stderr)
        return 2
    binary = Path(binary_arg).resolve()
    if not binary.is_file():
        print(f"binary not found: {binary}", file=sys.stderr)
        return 2
    PERF_DIR.mkdir(parents=True, exist_ok=True)
    work_root = Path(tempfile.mkdtemp(prefix="wqperf"))
    ctx = q.Context(binary, work_root, PERF_DIR)
    mock = q.MockProvider().start()
    ctx._mock = mock
    results = {}
    try:
        base = ctx.new_dir("perf-cli")
        repo, config, env = q.prepare_mock_project(ctx, base)
        results["cli_cold_start"] = measure_cli(ctx, base, env)
        print("cli_cold_start", results["cli_cold_start"]["p50"], results["cli_cold_start"]["samples"])
        rt_base = ctx.new_dir("perf-runtime")
        rt_repo, rt_config, rt_env = q.prepare_mock_project(ctx, rt_base)
        results["runtime_cold_start"] = measure_runtime_cold_start(ctx, rt_base, rt_repo, rt_config, rt_env)
        print("runtime_cold_start", results["runtime_cold_start"]["p50"], results["runtime_cold_start"]["samples"])
        for item in measure_agent_ops(ctx):
            results[item["category"]] = item
            print(item["category"], item["p50"], item["samples"])
        results["session_restore"] = measure_session_restore(ctx)
        print("session_restore", results["session_restore"]["p50"], results["session_restore"]["samples"])
        results["ipc_latency"] = measure_ipc(ctx)
        print("ipc_latency", results["ipc_latency"]["p50"], results["ipc_latency"]["samples"])
        tui_base = ctx.new_dir("perf-tui")
        tui_repo, tui_config, tui_env = q.prepare_mock_project(ctx, tui_base)
        results["tui_startup"] = measure_tui(ctx, tui_base, tui_repo, tui_config, tui_env)
        print("tui_startup", results["tui_startup"]["p50"], results["tui_startup"]["samples"])
        results["desktop_cold_start"] = measure_desktop_cold_start(ctx)
        print("desktop_cold_start", results["desktop_cold_start"]["p50"], results["desktop_cold_start"]["samples"])
        resources, idle = measure_resources_and_idle(ctx)
        results["worker_start"] = not_measured("worker_start", "persistent Worker start timing not driven by this script; P04 creates a Worker via CLI")
        results["mcp_start"] = not_measured("mcp_start", "MCP server cold-start timing not measured; L05/L06/L09 cover command dispatch")
        results["project_switch"] = not_measured("project_switch", "multi-project UI switch latency not measured; CLI project isolation covered by A/B/G")
        results["file_change_to_ui_update"] = not_measured("file_change_to_ui_update", "Desktop watcher-to-renderer latency not measured by the current Electron probe")
    finally:
        mock.stop()
        q._kill_processes_matching(str(work_root))
        shutil.rmtree(work_root, ignore_errors=True)
    payload = {
        "schema": "windows-native-qualification-performance/v1",
        "binary": str(binary),
        "binary_sha256": q.sha256_file(binary),
        "updated_at": q.utc_now(),
        "metrics": list(results.values()),
        "resources": resources,
        "short_idle_sampling": idle,
        "idle_soak_30_minutes": "DEFERRED_BY_USER",
        "short_stability": {
            "runtime_start_stop_cycles": results["runtime_cold_start"]["samples"],
            "shell_tool_launches": results["shell_start"]["samples"],
            "powershell_tool_launches": results["powershell_start"]["samples"],
            "tui_open_close": results["tui_startup"]["samples"],
            "desktop_cold_launches": results["desktop_cold_start"]["samples"],
            "session_restore_switches": results["session_restore"]["samples"],
            "not_run": {
                "100_session_switches": "only 25 CLI session restores measured; no renderer session-switch loop",
                "50_project_switches": "not driven",
                "30_mcp_start_stop": "not driven",
                "20_runtime_reconnects": "serve restart cycles measured; reconnect protocol loop covered by H06/H07 runner scenarios",
                "20_worktree_create_cleanup": "J06/J10 cover worktree concurrency/cleanup functional flow; no 20x loop",
                "20_worker_lifecycle": "not driven",
                "20_desktop_aux_windows": "not driven",
            },
        },
    }
    RESULTS_FILE.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print("performance results written", RESULTS_FILE)
    return 0


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    raise SystemExit(main(sys.argv[1:]))
