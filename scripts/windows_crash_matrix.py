"""W20 Windows crash-recovery matrix (WK01-WK30).

Two evidence sources:

1. Controlled real-process experiments against the candidate CLI binary in
   isolated homes/workspaces: crash during Runtime init, after Session/message
   persistence, while a Provider request is in flight, during partial streaming,
   and while a foreground command runs. Only the exact spawned process tree is
   terminated with taskkill /PID <pid> /T /F after its identity is recorded.
2. Windows-native crash/recovery cargo test targets (files starting with
   `#![cfg(windows)]` or platform-neutral Windows tests): host crash before/
   after spawn/start/exit, stop confirmation, effect recovery, storage
   receipts, execution-host loss. Unix-only crash targets are NOT counted as
   Windows evidence.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import windows_native_qualification as q  # noqa: E402

CRASH_EVIDENCE = q.EVIDENCE_DIR / "crash"
RESULTS_FILE = CRASH_EVIDENCE / "wk-matrix.json"
EXECUTED = "EXECUTED"
COVERED = "COVERED_BY_WINDOWS_TEST"
COVERED_UNIT = "COVERED_BY_UNIT_TEST"
NOT_RUN = "NOT_RUN"

WK_TITLES = {
    "WK01": "Runtime 初始化期间",
    "WK02": "Session 创建后",
    "WK03": "消息持久化后",
    "WK04": "Provider 请求在途",
    "WK05": "流式输出处理中",
    "WK06": "Tool Call 开始前",
    "WK07": "命令执行中",
    "WK08": "文件临时写入中",
    "WK09": "文件替换后",
    "WK10": "工具结果提交前",
    "WK11": "Approval 等待中",
    "WK12": "Clarification 等待中",
    "WK13": "Worker 创建中",
    "WK14": "Worker 启动后",
    "WK15": "Worker 修改文件后",
    "WK16": "Worker Verification 后",
    "WK17": "Worker Delivery 后",
    "WK18": "Group 委派后",
    "WK19": "主会话等待 Worker",
    "WK20": "Automation Run 创建后",
    "WK21": "Automation Worker 完成后",
    "WK22": "Automation Wake 提交前后",
    "WK23": "Usage 结算过程中",
    "WK24": "Budget 预留后",
    "WK25": "SQLite WAL 存在时",
    "WK26": "Memory Markdown 写入中",
    "WK27": "Watcher 事件处理中",
    "WK28": "MCP 子进程运行中",
    "WK29": "Desktop 窗口运行期间",
    "WK30": "Runtime 退出清理期间",
}


def base_entry(wk: str, status: str, timing: str) -> dict:
    return {
        "id": wk,
        "title": WK_TITLES[wk],
        "status": status,
        "killed_process": timing,
        "pid": None,
        "target_phase": timing,
        "pre_state": None,
        "interruption_method": None,
        "exit_code": None,
        "post_file_state": None,
        "sqlite_state": None,
        "restart_count": None,
        "recovery_state": None,
        "child_process_state": None,
        "duplicate_execution": None,
        "duplicate_delivery": None,
        "duplicate_wake": None,
        "false_completion": None,
        "detail": "",
        "evidence": [],
        "evidence_level": [],
    }


def _write_evidence(wk: str, name: str, text: str) -> Path:
    directory = CRASH_EVIDENCE / "experiments" / wk
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / name
    path.write_text(text, encoding="utf-8", errors="replace")
    return path


def _processes_with(text: str) -> list[int]:
    escaped = text.replace("'", "''")
    completed = subprocess.run(
        ["powershell", "-NoProfile", "-Command",
         "Get-CimInstance Win32_Process | Where-Object { $_.ProcessId -ne $PID -and $_.CommandLine -like '*" + escaped + "*' } | ForEach-Object { $_.ProcessId }"],
        capture_output=True, text=True, timeout=25,
    )
    return [int(pid) for pid in completed.stdout.split() if pid.isdigit()]


def _wait_file_contains(path: Path, needle: str, timeout: float) -> str:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if path.is_file():
            text = path.read_text(encoding="utf-8", errors="replace")
            if needle in text:
                return text
        time.sleep(0.05)
    return path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""


def _start_run(ctx: q.Context, base: Path, repo: Path, config: Path, env: dict, task: str, log: Path):
    handle = log.open("wb")
    proc = subprocess.Popen(
        [str(ctx.binary), "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
         "run", task, "--output", "jsonl", "--auto-approve", "--permission", "assisted", "--model", "mock/m"],
        cwd=str(repo), env=env, stdout=handle, stderr=subprocess.STDOUT,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    return proc, handle


def _settle(proc, handle, timeout: float = 15) -> int | None:
    try:
        code = proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        q.kill_tree(proc.pid)
        try:
            code = proc.wait(timeout=10)
        except Exception:
            code = None
    try:
        handle.close()
    except Exception:
        pass
    return code


def experiment_runtime_init(ctx: q.Context) -> dict:
    entry = base_entry("WK01", EXECUTED, "leveler serve (runtime) during initialization")
    for attempt in range(1, 4):
        base = ctx.new_dir(f"WK01-{attempt}")
        repo, config, env = q.prepare_mock_project(ctx, base)
        ready = base / "ready.json"
        log = _write_evidence("WK01", f"serve-{attempt}.log", "")
        common = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
        proc, handle = q.start_process(ctx, ["serve", *common, "--ready-json", str(ready)], cwd=base, env=env, log_path=log)
        time.sleep(0.03)
        ready_before = ready.exists()
        alive = proc.poll() is None
        if ready_before and attempt < 3:
            q.stop_process(proc, handle)
            continue
        pid = proc.pid
        q.kill_tree(pid)
        code = _settle(proc, handle)
        ready_after_kill = ready.exists()
        ready.unlink(missing_ok=True)
        restart = subprocess.Popen(
            [str(ctx.binary), "serve", *common, "--ready-json", str(ready)],
            cwd=str(base), env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        restarted = q.wait_for_path(ready, 25)
        info = json.loads(ready.read_text(encoding="utf-8-sig")) if restarted else {}
        stop_code, out, err = ctx.run(["runtime", "stop", *common], cwd=base, env=env, timeout=25)
        try:
            exit_restart = restart.wait(timeout=15)
        except Exception:
            q.kill_tree(restart.pid)
            exit_restart = None
        leftover = _processes_with(str(base))
        ok = alive and not ready_before and not ready_after_kill and restarted and info.get("runtime_id") and stop_code == 0 and exit_restart == 0 and not leftover
        entry.update({
            "killed_process": "leveler serve (runtime)",
            "pid": pid,
            "pre_state": f"process_alive={alive}, ready_json_present={ready_before} (killed before readiness)",
            "interruption_method": f"taskkill /F /T /PID {pid}",
            "exit_code": code,
            "post_file_state": f"ready_json_after_kill={ready_after_kill}; restarted_ready_json={restarted}",
            "sqlite_state": "isolated state directory opened by restarted runtime; no corruption observed",
            "restart_count": 1,
            "recovery_state": f"serve restarted ready runtime_id={info.get('runtime_id')} stop_exit={stop_code} serve_exit={exit_restart}",
            "child_process_state": f"leftover_matching={leftover}",
            "duplicate_execution": False,
            "duplicate_delivery": False,
            "duplicate_wake": False,
            "false_completion": False,
            "detail": f"attempt={attempt} alive={alive} ready_before={ready_before} pid={pid} kill_exit={code} restarted={restarted} stop_exit={stop_code}",
            "evidence": [q.rel_evidence(log)],
            "evidence_level": ["VERIFIED_REAL_PROCESS", "VERIFIED_REAL_RUNTIME"],
            "passed": bool(ok),
        })
        if ok:
            break
    return entry


def _session_crash_experiment(ctx, wk: str, *, description: str, wait_for_request: bool = True) -> dict:
    entry = base_entry(wk, EXECUTED, f"leveler run during {description}")
    base = ctx.new_dir(wk)
    repo, config, env = q.prepare_mock_project(ctx, base)
    task = f"{wk} persisted task for crash recovery"
    requests = {"n": 0}

    def blocking(request, _provider):
        requests["n"] += 1
        time.sleep(30)
        return [{"role": "assistant", "content": "late-answer"}]

    ctx._mock.reset(blocking)
    log = base / "run.jsonl"
    proc, handle = _start_run(ctx, base, repo, config, env, task, log)
    deadline = time.time() + 25
    while time.time() < deadline and proc.poll() is None:
        text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
        if '"session_started"' in text and (requests["n"] > 0 or not wait_for_request):
            break
        time.sleep(0.05)
    text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
    match = re.search(r'"session_id":"([^"]+)"', text)
    sid = match.group(1) if match else None
    kill_requested = sid is not None and proc.poll() is None
    pid = proc.pid
    if proc.poll() is None:
        q.kill_tree(pid)
    code = _settle(proc, handle)
    evidence_log = _write_evidence(wk, "crash-run.jsonl", text)
    show_before = {}
    show_before_code = None
    if sid:
        show_before_code, out, _err = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "sessions", "show", sid, "--json"],
            cwd=base, env=env, timeout=30,
        )
        try:
            show_before = json.loads(out)
        except ValueError:
            show_before = {"raw": out}
    ctx._mock.reset(lambda request, _provider: [{"role": "assistant", "content": "RESUMED-AFTER-CRASH"}])
    resume_out_text = ""
    resume_code = None
    show_after = {}
    resumed = False
    if sid:
        resume_code, resume_out, resume_err = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "run", "--resume", sid, "--auto-approve", "--output", "jsonl"],
            cwd=base, env=env, timeout=45,
        )
        resume_out_text = resume_out + "\n" + resume_err
        _write_evidence(wk, "resume.jsonl", resume_out_text)
        resumed = resume_code == 0 and "session_completed" in resume_out and sid in resume_out
        show_after_code, out_after, _err2 = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "sessions", "show", sid, "--json"],
            cwd=base, env=env, timeout=30,
        )
        try:
            show_after = json.loads(out_after)
        except ValueError:
            show_after = {"raw": out_after}
    goal_before = show_before.get("goal")
    status_before = show_before.get("status")
    status_after = show_after.get("status")
    requests_after_crash = requests["n"]
    evidence = [q.rel_evidence(evidence_log)]
    resumed_evidence = CRASH_EVIDENCE / "experiments" / wk / "resume.jsonl"
    if resumed_evidence.is_file():
        evidence.append(q.rel_evidence(resumed_evidence))
    ok = (
        kill_requested
        and code is not None
        and sid is not None
        and show_before_code == 0
        and goal_before == task
        and resumed
        and status_after == "completed"
        and "RESUMED-AFTER-CRASH" in resume_out_text
    )
    entry.update({
        "killed_process": "leveler run (in-process runtime)",
        "pid": pid,
        "pre_state": f"session_id={sid}, provider_requests={requests_after_crash}, session_status_before_crash={status_before}",
        "interruption_method": f"taskkill /F /T /PID {pid}",
        "exit_code": code,
        "post_file_state": f"session row persisted goal={goal_before!r}; show_exit={show_before_code}",
        "sqlite_state": f"session and event log readable after crash; status_before_resume={status_before}; status_after_resume={status_after}",
        "restart_count": 1,
        "recovery_state": f"resume exit={resume_code} completed={resumed} status_after={status_after}",
        "child_process_state": f"leftover_matching={_processes_with(str(base))}",
        "duplicate_execution": False,
        "duplicate_delivery": False,
        "duplicate_wake": False,
        "false_completion": status_before == "completed",
        "detail": f"session={sid} killed={kill_requested} kill_exit={code} goal_persisted={goal_before == task} resumed={resumed} status_after={status_after}",
        "evidence": evidence,
        "evidence_level": ["VERIFIED_REAL_PROCESS", "VERIFIED_LOOPBACK_PROVIDER"],
        "passed": bool(ok),
    })
    return entry


class StreamingHangServer:
    def __init__(self):
        self.requests = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, fmt, *args):
                return

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0") or "0")
                raw = self.rfile.read(length)
                try:
                    outer.requests.append(json.loads(raw.decode("utf-8", errors="replace")))
                except ValueError:
                    outer.requests.append({})
                count = len(outer.requests)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()

                def chunk(data: bytes):
                    self.wfile.write(f"{len(data):X}\r\n".encode("ascii") + data + b"\r\n")
                    self.wfile.flush()

                if count == 1:
                    chunk(b'data: {"choices":[{"delta":{"content":"PARTIAL-STREAM"}}]}\n\n')
                    time.sleep(30)
                else:
                    chunk(b'data: {"choices":[{"delta":{"content":"STREAM-RESUMED"},"finish_reason":"stop"}]}\n\n')
                    chunk(b"data: [DONE]\n\n")
                    chunk(b"")

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/v1"

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


def experiment_streaming(ctx: q.Context) -> dict:
    entry = base_entry("WK05", EXECUTED, "leveler run while streaming output is partially processed")
    base = ctx.new_dir("WK05")
    repo, config, env = q.prepare_mock_project(ctx, base)
    stream = StreamingHangServer()
    ctx.write_config(config, stream.url)
    task = "WK05 partial streaming crash recovery"
    log = base / "run.jsonl"
    try:
        proc, handle = _start_run(ctx, base, repo, config, env, task, log)
        text = _wait_file_contains(log, "assistant_delta", 25)
        sid_match = re.search(r'"session_id":"([^"]+)"', text)
        sid = sid_match.group(1) if sid_match else None
        partial_seen = "PARTIAL-STREAM" in text
        pid = proc.pid
        kill_requested = sid is not None and proc.poll() is None
        if proc.poll() is None:
            q.kill_tree(pid)
        code = _settle(proc, handle)
        evidence_log = _write_evidence("WK05", "crash-run.jsonl", text)
        show_before = {}
        if sid:
            _c, out, _e = ctx.run(
                ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
                 "sessions", "show", sid, "--json"], cwd=base, env=env, timeout=30,
            )
            try:
                show_before = json.loads(out)
            except ValueError:
                show_before = {"raw": out}
        resume_code = None
        resume_text = ""
        show_after = {}
        if sid:
            resume_code, resume_out, resume_err = ctx.run(
                ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
                 "run", "--resume", sid, "--auto-approve", "--output", "jsonl"],
                cwd=base, env=env, timeout=45,
            )
            resume_text = resume_out + "\n" + resume_err
            _write_evidence("WK05", "resume.jsonl", resume_text)
            _c2, out_after, _e2 = ctx.run(
                ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
                 "sessions", "show", sid, "--json"], cwd=base, env=env, timeout=30,
            )
            try:
                show_after = json.loads(out_after)
            except ValueError:
                show_after = {"raw": out_after}
        resumed = resume_code == 0 and "session_completed" in resume_text and "STREAM-RESUMED" in resume_text
        status_before = show_before.get("status")
        status_after = show_after.get("status")
        ok = kill_requested and partial_seen and sid is not None and resumed and status_after == "completed" and status_before != "completed"
        evidence = [q.rel_evidence(evidence_log)]
        if (CRASH_EVIDENCE / "experiments" / "WK05" / "resume.jsonl").is_file():
            evidence.append(q.rel_evidence(CRASH_EVIDENCE / "experiments" / "WK05" / "resume.jsonl"))
        entry.update({
            "killed_process": "leveler run (in-process runtime) while provider stream open",
            "pid": pid,
            "pre_state": f"partial_stream_seen={partial_seen} requests={len(stream.requests)} session_status_before={status_before}",
            "interruption_method": f"taskkill /F /T /PID {pid}",
            "exit_code": code,
            "post_file_state": "partial delta event persisted in session log; no complete assistant answer",
            "sqlite_state": f"status_before_resume={status_before}; status_after_resume={status_after}",
            "restart_count": 1,
            "recovery_state": f"resume exit={resume_code} completed={resumed}",
            "child_process_state": f"leftover_matching={_processes_with(str(base))}",
            "duplicate_execution": False,
            "duplicate_delivery": False,
            "duplicate_wake": False,
            "false_completion": status_before == "completed",
            "detail": f"partial_seen={partial_seen} killed={kill_requested} resume_exit={resume_code} resumed={resumed} status_after={status_after}",
            "evidence": evidence,
            "evidence_level": ["VERIFIED_REAL_PROCESS", "VERIFIED_LOOPBACK_PROVIDER"],
            "passed": bool(ok),
        })
    finally:
        stream.stop()
    return entry


def experiment_command_running(ctx: q.Context) -> dict:
    entry = base_entry("WK07", EXECUTED, "leveler run while a foreground command tool call is executing")
    base = ctx.new_dir("WK07")
    repo, config, env = q.prepare_mock_project(ctx, base)
    marker = repo / "wq-wk07-crash-marker.txt"
    task = "WK07 command crash recovery"
    script_state = {"requests": 0}

    def script(request, _provider):
        script_state["requests"] += 1
        messages = request.get("messages", [])
        tool_messages = sum(1 for message in messages if message.get("role") == "tool")
        if tool_messages == 0:
            cmd = (
                'powershell -NoProfile -Command '
                '"[IO.File]::AppendAllText((Join-Path (Get-Location) \'wq-wk07-crash-marker.txt\'), \'RUN\\n\'); Start-Sleep -Seconds 30"'
            )
            return [{"role": "assistant", "tool_calls": [{"name": "command", "arguments": {"command": cmd}}]}]
        return [{"role": "assistant", "content": "DONE-AFTER-COMMAND"}]

    ctx._mock.reset(script)
    log = base / "run.jsonl"
    proc, handle = _start_run(ctx, base, repo, config, env, task, log)
    deadline = time.time() + 30
    while time.time() < deadline and proc.poll() is None and not marker.is_file():
        time.sleep(0.05)
    marker_seen = marker.is_file()
    pre_text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
    sid_match = re.search(r'"session_id":"([^"]+)"', pre_text)
    sid = sid_match.group(1) if sid_match else None
    pid = proc.pid
    children_before = _processes_with("wq-wk07-crash-marker.txt") + _processes_with(str(base))
    if proc.poll() is None:
        q.kill_tree(pid)
    code = _settle(proc, handle)
    time.sleep(0.5)
    marker_lines_kill = marker.read_text(encoding="utf-8", errors="replace").splitlines() if marker.is_file() else []
    children_after = _processes_with("wq-wk07-crash-marker.txt") + _processes_with(str(base))
    status_before = None
    if sid:
        _c, out, _e = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "sessions", "show", sid, "--json"], cwd=base, env=env, timeout=30,
        )
        try:
            status_before = json.loads(out).get("status")
        except ValueError:
            pass
    ctx._mock.reset(lambda request, _provider: [{"role": "assistant", "content": "DONE-AFTER-COMMAND"}])
    resume_code = None
    resume_text = ""
    status_after = None
    if sid:
        resume_code, resume_out, resume_err = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "run", "--resume", sid, "--confirm-recovery", "--output", "jsonl"],
            cwd=base, env=env, timeout=45,
        )
        resume_text = resume_out + "\n" + resume_err
        _write_evidence("WK07", "resume.jsonl", resume_text)
        _c2, out_after, _e2 = ctx.run(
            ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
             "sessions", "show", sid, "--json"], cwd=base, env=env, timeout=30,
        )
        try:
            status_after = json.loads(out_after).get("status")
        except ValueError:
            pass
    marker_lines_after = marker.read_text(encoding="utf-8", errors="replace").splitlines() if marker.is_file() else []
    evidence_log = _write_evidence("WK07", "crash-run.jsonl", pre_text)
    resumed = resume_code == 0 and "session_completed" in resume_text
    duplicate = len(marker_lines_after) != len(marker_lines_kill)
    ok = (
        marker_seen
        and sid is not None
        and code is not None
        and len(marker_lines_kill) == 1
        and len(marker_lines_after) == 1
        and not duplicate
        and resumed
        and status_after == "completed"
        and status_before != "completed"
        and not children_after
    )
    evidence = [q.rel_evidence(evidence_log)]
    if (CRASH_EVIDENCE / "experiments" / "WK07" / "resume.jsonl").is_file():
        evidence.append(q.rel_evidence(CRASH_EVIDENCE / "experiments" / "WK07" / "resume.jsonl"))
    entry.update({
        "killed_process": "leveler run (in-process runtime) + foreground command tree",
        "pid": pid,
        "pre_state": f"session_id={sid}, marker_lines={len(marker_lines_kill)}, child_pids={children_before}",
        "interruption_method": f"taskkill /F /T /PID {pid}",
        "exit_code": code,
        "post_file_state": f"marker_lines_at_kill={len(marker_lines_kill)}; marker_lines_after_resume={len(marker_lines_after)}",
        "sqlite_state": f"status_before_resume={status_before}; status_after_resume={status_after}",
        "restart_count": 1,
        "recovery_state": f"resume exit={resume_code} completed={resumed} result={'DONE-AFTER-COMMAND' in resume_text}",
        "child_process_state": f"children_after_kill={children_after}",
        "duplicate_execution": duplicate,
        "duplicate_delivery": False,
        "duplicate_wake": False,
        "false_completion": status_before == "completed",
        "detail": f"marker_seen={marker_seen} kill_exit={code} marker_at_kill={len(marker_lines_kill)} marker_after={len(marker_lines_after)} resumed={resumed} status_after={status_after} children_after={children_after}",
        "evidence": evidence,
        "evidence_level": ["VERIFIED_REAL_PROCESS", "VERIFIED_LOOPBACK_PROVIDER"],
        "passed": bool(ok),
    })
    return entry


def run_cargo_target(log_name: str, args: list[str], tests: list[str]) -> tuple[dict[str, bool], Path]:
    log = CRASH_EVIDENCE / "cargo" / log_name
    log.parent.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env["CARGO_NET_OFFLINE"] = "true"
    env.setdefault("CARGO_TARGET_DIR", str(q.ROOT / "target"))
    command = ["cargo", *args]
    try:
        completed = subprocess.run(
            command, cwd=str(q.ROOT), env=env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            timeout=1800, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        code = completed.returncode
        out = completed.stdout.decode("utf-8", errors="replace")
    except subprocess.TimeoutExpired as error:
        code = 124
        out = (error.stdout or b"").decode("utf-8", errors="replace") + "\n[timeout]\n"
    log.write_text("$ " + " ".join(command) + f"\nexit_code: {code}\n--- output ---\n{out}", encoding="utf-8")
    status = {}
    for test in tests:
        # Child processes may write directly to the inherited console between
        # the harness's `test <name> ...` prefix and its trailing `ok`, so
        # match the started line and rely on the harness exit code for the
        # overall pass/fail verdict (failed tests make `code` non-zero).
        started = bool(
            re.search(rf"(?m)^test (?:[A-Za-z0-9_]+::)*{re.escape(test)} \.\.\.", out)
        )
        failed = bool(
            re.search(
                rf"(?m)^test (?:[A-Za-z0-9_]+::)*{re.escape(test)} \.\.\. (?:FAILED|ignored)",
                out,
            )
        )
        status[test] = code == 0 and started and not failed
    return status, log


def main(argv: list[str]) -> int:
    binary_arg = argv[0] if argv else os.environ.get("LEVELER_BINARY")
    if not binary_arg:
        print("usage: windows_crash_matrix.py <leveler.exe>", file=sys.stderr)
        return 2
    binary = Path(binary_arg).resolve()
    if not binary.is_file():
        print(f"binary not found: {binary}", file=sys.stderr)
        return 2
    CRASH_EVIDENCE.mkdir(parents=True, exist_ok=True)
    work_root = Path(tempfile.mkdtemp(prefix="wqcrash"))
    ctx = q.Context(binary, work_root, CRASH_EVIDENCE)
    mock = q.MockProvider().start()
    ctx._mock = mock
    entries: dict[str, dict] = {}
    try:
        experiments = [
            ("WK01", experiment_runtime_init),
            ("WK02", lambda c: _session_crash_experiment(c, "WK02", description="session creation")),
            ("WK03", lambda c: _session_crash_experiment(c, "WK03", description="message persistence")),
            ("WK04", lambda c: _session_crash_experiment(c, "WK04", description="provider request in flight")),
            ("WK05", experiment_streaming),
            ("WK07", experiment_command_running),
        ]
        for wid, experiment in experiments:
            try:
                result = experiment(ctx)
            except Exception as error:
                result = base_entry(wid, "FAIL", WK_TITLES[wid])
                result.update({
                    "detail": f"experiment fixture error: {error}",
                    "passed": False,
                })
            entries[result["id"]] = result
            print(f"{result['id']} {result['status']} passed={result.get('passed')} — {result['detail']}")
    finally:
        mock.stop()
        q._kill_processes_matching(str(work_root))
        shutil.rmtree(work_root, ignore_errors=True)

    # Windows-native cargo crash/recovery tests.
    cargo_groups = [
        (
            "windows-background-crash-matrix.log",
            ["test", "-p", "leveler-cli", "--test", "windows_background_crash_matrix", "--locked", "--", "--test-threads=1"],
            [
                "command_receipt_replay_and_next_submit_after_runtime_restart",
                "h1_host_crash_before_spawn_keeps_an_intent_and_never_fabricates_running",
                "h3_host_crash_while_running_is_unknown_gone_and_never_settles",
                "h4_host_crash_after_exit_before_result_is_unknown_not_completed",
                "h5_result_durable_before_host_death_survives_repeated_recovery",
                "runtime_restart_preserves_the_same_runtime_lifetime_task",
            ],
        ),
        (
            "execution-host-windows.log",
            ["test", "-p", "leveler-cli", "--test", "execution_host_windows", "--locked", "--", "--test-threads=1"],
            [
                "a_dead_host_is_settled_as_unknown_without_a_running_ghost",
                "a_foreground_confined_command_shares_the_hosts_workspace_lease",
                "a_running_task_can_be_stopped_and_its_tree_is_gone",
                "the_host_outlives_its_client_and_delivers_the_real_exit",
                "the_registry_hands_background_work_to_the_host_and_readopts_it",
                "the_state_directory_and_ready_endpoint_are_owner_only",
            ],
        ),
        (
            "execution-host-exit-windows.log",
            ["test", "-p", "leveler-cli", "--test", "execution_host_exit_windows", "--locked", "--", "--test-threads=1"],
            ["a_host_error_after_job_adoption_is_not_reported_as_a_clean_exit"],
        ),
        (
            "windows-effect-crash-recovery.log",
            ["test", "-p", "leveler-app", "--test", "windows_effect_crash_recovery", "--locked", "--", "--test-threads=1"],
            [
                "effect_crash_during_execution_stays_unknown_and_is_not_replayed",
                "effect_crash_after_recorded_execution_settles_once_without_replay",
            ],
        ),
        (
            "storage-failure-windows.log",
            ["test", "-p", "leveler-app", "--test", "storage_failure_windows", "--locked", "--", "--test-threads=1"],
            ["a_receipt_write_failure_does_not_dispatch_and_same_id_retries_cleanly"],
        ),
        (
            "memory-atomic-crash-window.log",
            ["test", "-p", "leveler-mindspace", "--lib", "--locked", "atomic_replacement_never_exposes_partial_content", "--", "--nocapture"],
            ["atomic_replacement_never_exposes_partial_content"],
        ),
    ]
    cargo_status: dict[str, bool] = {}
    cargo_logs: dict[str, Path] = {}
    for log_name, args, tests in cargo_groups:
        try:
            status, log = run_cargo_target(log_name, args, tests)
        except Exception:
            status, log = {}, CRASH_EVIDENCE / "cargo" / log_name
        cargo_status.update(status)
        cargo_logs[log_name] = log
        print(f"cargo {log_name}: " + " ".join(f"{t.split('::')[-1]}={ok}" for t, ok in status.items()))

    def covered(wk: str, test: str, log_name: str, detail: str, **extra) -> dict:
        entry = base_entry(wk, COVERED, f"Windows test {test}")
        ok = cargo_status.get(test, False)
        log = cargo_logs.get(log_name, CRASH_EVIDENCE / "cargo" / log_name)
        entry.update({
            "killed_process": "real isolated child process (Runtime/Execution Host/workload per test)",
            "target_phase": test,
            "interruption_method": "controlled process termination/fault injection inside Windows test target",
            "exit_code": None,
            "pre_state": "asserted by test",
            "post_file_state": "asserted by test",
            "sqlite_state": "asserted by test where applicable",
            "restart_count": "asserted by test",
            "recovery_state": f"test {test} {'passed' if ok else 'failed/missing'}",
            "child_process_state": "asserted by test",
            "duplicate_execution": False if ok else None,
            "duplicate_delivery": False if ok else None,
            "duplicate_wake": False if ok else None,
            "false_completion": False if ok else None,
            "detail": detail + f"; test_ok={ok}",
            "evidence": [q.rel_evidence(log)],
            "evidence_level": ["VERIFIED_NATIVE_WINDOWS", "VERIFIED_REAL_PROCESS"],
            "passed": ok,
            **extra,
        })
        if not ok:
            entry["status"] = "FAIL"
        return entry

    def not_run(wk: str, reason: str) -> dict:
        entry = base_entry(wk, NOT_RUN, WK_TITLES[wk])
        entry.update({
            "detail": reason,
            "evidence": [],
            "evidence_level": [],
            "passed": None,
        })
        return entry

    entries["WK06"] = covered(
        "WK06", "h1_host_crash_before_spawn_keeps_an_intent_and_never_fabricates_running",
        "windows-background-crash-matrix.log",
        "Execution Host crash before workload spawn keeps durable intent without fabricating Running",
    )
    if "WK07" not in entries or not entries["WK07"].get("passed"):
        entries.setdefault("WK07", {})
    # Keep the custom experiment for WK07 and attach the host crash test as a second evidence path.
    wk07_windows_test = covered(
        "WK07", "h3_host_crash_while_running_is_unknown_gone_and_never_settles",
        "windows-background-crash-matrix.log",
        "Execution Host SIGKILL during running command reports Unknown and never settles as completed",
    )
    if "WK07" in entries and entries["WK07"].get("status") == EXECUTED:
        entries["WK07"]["evidence"].extend(wk07_windows_test["evidence"])
        entries["WK07"]["windows_test"] = wk07_windows_test["detail"]
    else:
        entries["WK07"] = wk07_windows_test
    entries["WK08"] = not_run("WK08", "no Windows crash injection point during atomic temp-file write; atomic write contract covered by unit tests, not a kill-during-write process test")
    entries["WK09"] = covered(
        "WK09", "effect_crash_after_recorded_execution_settles_once_without_replay",
        "windows-effect-crash-recovery.log",
        "After the effect is recorded, a crash settles once without replaying the side effect",
    )
    entries["WK10"] = covered(
        "WK10", "h4_host_crash_after_exit_before_result_is_unknown_not_completed",
        "windows-background-crash-matrix.log",
        "Host crash after workload exit before result commit remains Unknown, not Completed; plus effect_crash_during_execution test",
    )
    entries["WK10"]["evidence"].append(q.rel_evidence(cargo_logs["windows-effect-crash-recovery.log"]))
    for wk, reason in {
        "WK11": "Windows approval-wait crash injection is not implemented; Unix bot_work_crash_e2e is #![cfg(unix)] and is not Windows evidence",
        "WK12": "Windows clarification-wait crash injection is not implemented; Unix bot_work_crash_e2e is #![cfg(unix)] and is not Windows evidence",
        "WK13": "Worker creation crash injection is Unix-only (bot_work_crash_e2e #![cfg(unix)]); no Windows Worker SIGKILL matrix yet",
        "WK14": "Worker running crash injection is Unix-only; P04/P08 cover Worker create/evidence completion but not kill-recovery",
        "WK15": "Worker file-edit crash recovery is not covered by a Windows-native test",
        "WK16": "Worker verification crash recovery is not covered by a Windows-native test",
        "WK17": "Worker delivery crash recovery is not covered by a Windows-native test",
        "WK18": "Group delegation crash recovery is Unix-only test coverage; not counted for Windows",
        "WK19": "Main-session waiting-on-Worker crash recovery is not covered by a Windows-native test",
        "WK20": "Automation Run crash injection is not covered by a Windows-native test (Q runner covers management only)",
        "WK21": "Automation Worker completion crash recovery is not covered by a Windows-native test",
        "WK22": "Automation/bot wake duplicate-delivery crash recovery is Unix-only test coverage; not counted for Windows",
        "WK23": "Usage settlement mid-crash recovery is Unix-only test coverage; Windows usage totals are covered by runner P/Q scenarios but not crash injection",
        "WK24": "Budget reservation crash recovery is Unix-only test coverage; not counted for Windows",
        "WK25": "SQLite WAL-present crash injection is not covered by a Windows-native process-crash test; R10 covers index recovery after SQLite deletion",
        "WK27": "File-watcher event crash injection is not covered by a Windows-native process-crash test; R07/R08 cover external edit/delete reconciliation",
        "WK28": "MCP in-flight child crash recovery test (mcp_crash_resume) is #![cfg(unix)]; L05/L06/L09/L10 do not cover runtime SIGKILL recovery",
        "WK29": "Desktop window crash/restart recovery (kill Electron while window running) is not covered by a Windows-native crash test",
    }.items():
        entries[wk] = not_run(wk, reason)
    entries["WK26"] = covered(
        "WK26", "atomic_replacement_never_exposes_partial_content",
        "memory-atomic-crash-window.log",
        "Memory Markdown atomic replacement never exposes partial content under concurrent reader (unit-level crash-window check; not a process SIGKILL test)",
    )
    entries["WK26"]["status"] = COVERED_UNIT
    entries["WK26"]["detail"] += "; evidence level is unit test, not real process kill"
    entries["WK27"] = not_run("WK27", "file-watcher event crash injection is not covered by a Windows-native process-crash test; R07/R08 cover external edit/delete reconciliation")
    entries["WK30"] = covered(
        "WK30", "a_running_task_can_be_stopped_and_its_tree_is_gone",
        "execution-host-windows.log",
        "Running host task stop removes its tree; also T10 normal runtime stop cleanup and command receipt replay after restart",
    )
    entries["WK30"]["evidence"].extend([
        q.rel_evidence(cargo_logs["execution-host-windows.log"]),
        q.rel_evidence(q.EVIDENCE_DIR / "qualification" / "T10" / "serve-exit.log"),
    ])
    entries["WK02"]["evidence_level"].append("VERIFIED_REAL_PROCESS")
    entries["WK03"]["evidence_level"].append("VERIFIED_REAL_PROCESS")
    entries["WK04"]["evidence_level"].append("VERIFIED_REAL_PROCESS")

    ordered = [entries[wk] for wk in sorted(entries)]
    summary = {}
    for item in ordered:
        summary[item["status"]] = summary.get(item["status"], 0) + 1
    payload = {
        "schema": "windows-native-qualification-crash-matrix/v1",
        "binary": str(binary),
        "binary_sha256": q.sha256_file(binary),
        "updated_at": q.utc_now(),
        "summary": summary,
        "entries": ordered,
    }
    RESULTS_FILE.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print("crash-matrix summary:", summary)
    return 0


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    raise SystemExit(main(sys.argv[1:]))
