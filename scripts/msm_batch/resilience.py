"""Run isolated MSM release benchmarks, migration and crash recovery checks."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import sqlite3
import shutil
from contextlib import closing
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

from engine import fence_fixture_git

ROOT = Path(__file__).resolve().parents[2]
SCALE = {"SCALE-S": 100, "SCALE-M": 1000, "SCALE-L": 10000, "SCALE-XL": 50000}
CASES = {"scale": list(SCALE), "migration": ["MIGRATION"],
         "crash": [f"MSM-K{n:02d}" for n in range(1, 31)]}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def sha256(file):
    digest = hashlib.sha256()
    with file.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def build_tests(package, targets, *, release=False, barriers=False):
    cmd = ["cargo", "test", "-p", package, "--locked",
           "--no-run", "--message-format=json-render-diagnostics"]
    for target in targets:
        cmd.extend(["--test", target])
    if release:
        cmd.append("--release")
    if barriers:
        cmd.extend(["--features", "test-crash-barrier"])
    log = subprocess.check_output(cmd, text=True, cwd=ROOT)
    artifacts = [json.loads(line) for line in log.splitlines()]
    binaries = {r["target"]["name"]: Path(r["executable"]) for r in artifacts
                if r.get("executable") and r["target"]["name"] in targets}
    require(set(binaries) == set(targets), "missing cargo test executable")
    return binaries


def build(package, target, **options):
    return build_tests(package, [target], **options)[target]


def isolated(root):
    env = {"PATH": os.defpath, "LANG": "en_US.UTF-8", "RUST_MIN_STACK": "8388608"}
    for key, directory in [("HOME", "home"), ("LEVELER_HOME", "home/leveler"),
                           ("TMPDIR", "scratch"), ("XDG_CONFIG_HOME", "config"),
                           ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"),
                           ("XDG_RUNTIME_DIR", "runtime")]:
        path = root / directory
        path.mkdir(mode=0o700)
        require(path.resolve().is_relative_to(root), "invalid isolation root")
        env[key] = str(path)
    (root / "project").mkdir(mode=0o700)
    fence_fixture_git(root, env)
    return env


def sample_process(pid):
    if sys.platform == "darwin":
        ps = subprocess.run(["ps", "-p", str(pid), "-o", "rss="],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        threads = subprocess.run(["ps", "-M", "-p", str(pid)],
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        fds = subprocess.run(["lsof", "-nP", "-a", "-p", str(pid), "-Ff"],
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        rss = [int(v) for v in ps.stdout.split() if v.isdecimal()]
        if rss and fds.stdout:
            return {"rss_kib": max(rss), "threads": len(threads.stdout.splitlines()) - 1,
                    "descriptors": sum(f.startswith("f") and f[1:].isdigit()
                                       for f in fds.stdout.splitlines())}
    elif Path(f"/proc/{pid}/status").exists():
        proc = Path(f"/proc/{pid}")
        try:
            status = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines())
            return {"rss_kib": int(status["VmRSS"].split()[0]), "threads": int(status["Threads"]),
                    "descriptors": len(list((proc / "fd").iterdir()))}
        except (OSError, KeyError):
            pass
    return None


def measure(binary, case, root, env, record):
    tier = case.split("-")[1]
    samples = []
    deadline = time.monotonic() + 7200
    with (root / "scale.log").open("w+") as output:
        proc = subprocess.Popen([binary, "--ignored", "--nocapture", "--exact", "measure_vault"],
                                env=dict(env, MSM_SCALE_TIER=tier), cwd=root / "project",
                                stdout=output, stderr=subprocess.STDOUT, text=True)
        try:
            next_sample = time.monotonic() + 0.1
            while True:
                pid, status, usage = os.wait4(proc.pid, os.WNOHANG)
                if pid:
                    proc.returncode = os.waitstatus_to_exitcode(status)
                    break
                require(time.monotonic() < deadline, "scale timeout")
                if time.monotonic() >= next_sample:
                    if (snapshot := sample_process(proc.pid)):
                        samples.append(snapshot)
                    next_sample = time.monotonic() + 3
                time.sleep(0.05)
        finally:
            if proc.returncode is None:
                proc.kill()
                proc.wait()
        output.seek(0)
        log = output.read()
    record.update(process_samples=samples, user_seconds=usage.ru_utime,
                  system_seconds=usage.ru_stime, peak_rss_bytes=usage.ru_maxrss *
                  (1 if sys.platform == "darwin" else 1024))
    require(proc.returncode == 0, log[-2400:])
    result = next(json.loads(line[10:]) for line in log.splitlines() if line.startswith("MSM_SCALE "))
    require(result["documents"] == SCALE[case] and result["facts"] == SCALE[case] * 10, "tier mismatch")
    for name in ("recall", "fulltext_search", "candidate_rank"):
        require(result["summary"][name]["count"] >= 30, "insufficient samples")
    record.update(result)


def markdown(vault):
    return {str(p.relative_to(vault)): sha256(p)
            for p in sorted(vault.rglob("*.md")) if p.is_file()}


def state_snapshot(home):
    # Reading a hot journal may itself finish recovery. Inspect byte copies of
    # the stopped child's databases so only product code can repair the fixture.
    queries = {
        "commit_intents": "SELECT phase,COUNT(*) FROM commit_intents GROUP BY phase ORDER BY phase",
        "tombstones": "SELECT status,COUNT(*) FROM tombstones GROUP BY status ORDER BY status",
        "index_health": "SELECT dirty FROM index_health ORDER BY space_id",
        "proposals": "SELECT state,COUNT(*) FROM proposals GROUP BY state ORDER BY state",
        "capture_jobs": ("SELECT status,attempt,lease_owner IS NOT NULL,from_turn,through_turn "
                         "FROM capture_jobs ORDER BY rowid"),
        "capture_sessions": ("SELECT requested_cursor,captured_cursor,indexed_cursor "
                             "FROM capture_sessions ORDER BY rowid"),
        "model_requests": ("SELECT id,kind,input_tokens,output_tokens FROM model_requests "
                           "WHERE kind LIKE 'memory%' ORDER BY rowid"),
    }
    data = {}
    for source in sorted(home.rglob("*")):
        if not source.is_file() or source.suffix not in {".sqlite", ".sqlite3", ".db"}:
            continue
        with TemporaryDirectory(dir=home.parent) as temp:
            target = Path(temp) / source.name
            for suffix in ("", "-wal", "-journal"):
                original = Path(str(source) + suffix)
                if original.exists():
                    shutil.copyfile(original, str(target) + suffix)
            with closing(sqlite3.connect(target)) as db:
                require(db.execute("PRAGMA quick_check").fetchone()[0] == "ok", "SQLite integrity")
                tables = {r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
                for table, query in queries.items():
                    if table in tables:
                        data.setdefault(table, []).extend(db.execute(query).fetchall())
    return data


def crash(binary, case, root, env, record):
    key = case.split("-")[1]
    home = Path(env["LEVELER_HOME"])
    work = root / "project"
    vault = home / "mindspace/vault"
    cmd = [binary, "--ignored", "--nocapture", "--exact", "checkpoint"]
    env = dict(env, MSM_CASE=key)
    record.update(signals=[], restarts=[], provider="isolated local protocol fixture")

    def run(phase):
        child = subprocess.Popen(cmd, cwd=work, env=dict(env, MSM_PHASE=phase),
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            output = child.communicate(timeout=75)[0]
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
        require(child.returncode == 0, f"{phase} failed: {output[-2000:]}")
        result = next(json.loads(line[13:]) for line in output.splitlines()
                      if line.startswith("MSM_RECOVERY "))
        return {"pid": child.pid, "outcome": result, "vault": markdown(vault),
                "state": state_snapshot(home) if phase == "recovery" else None,
                "calls": [row for row in output.splitlines() if row.startswith(("MSM_CAPTURE_COUNT", "MSM_DREAM_COUNT"))]}

    def interrupt(phase, checkpoint):
        nonce = uuid4().hex
        marker = home / f".msm-hit-{nonce}"
        with (root / f"{phase}.log").open("w+") as log:
            child = subprocess.Popen(cmd, cwd=work,
                                     env=dict(env, MSM_PHASE=phase, MSM_BARRIER=checkpoint,
                                              MSM_BARRIER_NONCE=nonce),
                                     stdout=log, stderr=subprocess.STDOUT)
            try:
                deadline = time.monotonic() + 90
                while not (marker.is_file() and marker.read_bytes().endswith(b"\n")):
                    if child.poll() is not None or time.monotonic() > deadline:
                        log.seek(0)
                        raise RuntimeError(f"missed {checkpoint}: {log.read()[-2200:]}")
                    time.sleep(0.01)
                require(marker.read_text() == f"{checkpoint} {nonce} {child.pid}\n", "wrong child")
                if key == "K26":
                    record["contender"] = run("contender")
                require(child.poll() is None, "child exited before signal")
                child.send_signal(signal.SIGKILL)
                code = child.wait(timeout=20)
                require(code == -signal.SIGKILL, f"unexpected child exit {code}")
                record["signals"].append({"phase": phase, "checkpoint": checkpoint,
                                          "pid": child.pid, "nonce": nonce, "exit": code,
                                          "signal": "SIGKILL", "vault": markdown(vault),
                                          "state": state_snapshot(home)})
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()

    interrupt("seed", "K03" if key == "K30" else key)
    if key == "K30":
        interrupt("interrupted", key)
    if key == "K23" and "MSM_EDIT_AFTER_CRASH" in env:
        source = next(p for p in vault.rglob("*.md") if "amberfact" in p.read_text())
        source.write_text(source.read_text() + "\n- manualaftercrash\n")
        record["edited_source_hash"] = sha256(source)
    for _ in range(2):
        record["restarts"].append(run("recovery"))
    a, b = record["restarts"]
    require(a["vault"] == b["vault"], "Markdown changed on second restart")
    require(a["outcome"] == b["outcome"], "state changed on second restart")
    require(a["state"] == b["state"], "durable state or billing changed on second restart")
    if key == "K23":
        if "MSM_EDIT_AFTER_CRASH" in env:
            require(record["edited_source_hash"] == sha256(source), "recovery overwrote a user edit")
        else:
            record["edited_control"] = {}
            with TemporaryDirectory(dir=root) as another:
                control = Path(another)
                crash(binary, case, control, dict(isolated(control), MSM_EDIT_AFTER_CRASH="1"),
                      record["edited_control"])
    snapshot = record["signals"][0]["state"]
    if key == "K10":
        require(snapshot["index_health"] == [(1,)], "unfenced incremental index update")
        require(a["state"]["index_health"] == [(0,)], "recovery left the index dirty")
    if key in {"K13", "K28"}:
        paid = snapshot["model_requests"]
        settled = a["state"]["model_requests"]
        require(len(paid) == 1 and paid[0][2:] == (100, 20), "usage not durable before kill")
        require(settled.count(paid[0]) == 1, "original usage duplicated or lost")
        require(len(settled) == len(paid) + int(a["calls"][0].split()[1]), "unmatched ledger rows")
    if a["calls"]:
        # K12, K17 and K20 die with a provider request in flight. The remote
        # settlement of those calls is unknown. Count completed responses and
        # retain unknown outcomes separately, without claiming zero cost.
        if key in {"K12", "K17", "K20"}:
            record["in_flight_settlement"] = "UNKNOWN"
        before = snapshot.get("model_requests", [])
        settled = a["state"].get("model_requests", [])
        require(len({r[0] for r in settled}) == len(settled), "duplicate request id")
        require(all(r in settled for r in before), "committed request lost or modified")
        require(all(int(row.split()[1]) == 0 for row in b["calls"]), "request on second restart")
        for row in a["calls"]:
            tag, count, *_ = row.split()
            kind = {"MSM_CAPTURE_COUNT": "memory_capture", "MSM_DREAM_COUNT": "memory_dream"}[tag]
            new = [r for r in settled if r[1] == kind and r not in before]
            require(len(new) == int(count) and all(r[2:] == (100, 20) for r in new),
                    f"{kind} response count or usage mismatch")


def migrate(binary, case, root, env, record):
    env = dict(env, LEVELER_LANG="en", NO_COLOR="1")
    home = Path(env["LEVELER_HOME"])
    vault = home / "mindspace/vault"
    (home / "config.toml").write_text("""
[assist]
prompt_suggestions = false
away_summary = false
[memory]
rollout = "active"
[mindspace]
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
""")
    legacy = home / "memory"
    for name, title in (("global/topics/one.md", "Copper"),
                        ("global/topics/two.md", "Cobalt"),
                        ("workspaces/project-a/topics/three.md", "Silver")):
        file = legacy / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(f"# {title}\n\n{title}fixture.\n")
    source = markdown(legacy)
    record.update(commands=[], source_before=source)

    def command(*args):
        p = subprocess.run([binary, "memory", *args], cwd=root / "project",
                           env=env, capture_output=True, text=True, timeout=90)
        require(p.returncode == 0, f"{args} {p.stderr[-1800:]} {p.stdout[-500:]}")
        result = json.loads(p.stdout) if "--json" in args else {}
        record["commands"].append(dict(command=args, output={k: v for k, v in result.items()
                                                            if isinstance(v, (int, bool))}))
        require(not result.get("errors"), str(result["errors"]) if result.get("errors") else "")
        require(source == markdown(legacy), "changed source files")
        return result

    def step(action):
        return command("migrate", f"--{action}", "--json")

    require(step("preview")["ready"] == 3 and not vault.exists(), "preview must be read-only")
    command("remember", "Independentfixture")
    untouched = markdown(vault)
    require(step("apply")["applied"] == 3, "apply did not import three notes")
    imported = markdown(vault)
    require(step("preview")["already_migrated"] == 3, "preview did not recognize applied notes")
    require(step("apply")["skipped"] == 3 and imported == markdown(vault), "non-idempotent apply")
    edited = next(p for p in vault.rglob("*.md") if "Copperfixture" in p.read_text())
    edited.write_text(edited.read_text() + "\nHandwrittenfixture\n")
    sha = sha256(edited)
    for expect in (2, 0):
        result = step("rollback")
        require(result["removed"] == expect and result["skipped_edited"] == 1, "rollback counts")
        require(edited.is_file() and sha256(edited) == sha, "rollback damaged user change")
        require(markdown(vault) == {**untouched, str(edited.relative_to(vault)): sha},
                "rollback left partial files or touched unrelated data")
    # A new source exercises the same journal after a rollback. A previously
    # forgotten note must not be silently resurrected by the repeated run.
    (legacy / "global/topics/new.md").write_text("# Brass\n\nBrassfixture.\n")
    source = markdown(legacy)
    reapply = step("apply")
    require(reapply["applied"] >= 1 and step("apply")["applied"] == 0, "migration not reusable")
    require(sha256(edited) == sha, "apply replaced a user-edited note")
    restored = step("rollback")
    require(restored["removed"] == reapply["applied"], "new imports not reversible")
    require(markdown(vault) == {**untouched, str(edited.relative_to(vault)): sha},
            "rollback lost user content")
    record.update(source_after=markdown(legacy), vault_after=markdown(vault), edited_hash=sha)


def portability(root, env, record):
    targets = ["markdown_recovery", "msm_portability_resilience", "search_and_index", "vault_consistency"]
    record["portability"] = {}
    for name, binary in build_tests("leveler-mindspace", targets).items():
        result = subprocess.run([binary, "--test-threads=1", "--color=never"], env=env,
                                cwd=root / "project", text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=180)
        tests = [line[5:-7] for line in result.stdout.splitlines()
                 if line.startswith("test ") and line.endswith(" ... ok")]
        record["portability"][name] = {"binary_sha256": sha256(binary), "passed": tests}
        require(result.returncode == 0 and tests and "0 ignored;" in result.stdout,
                f"{name}: {result.stdout[-1600:]}")


def measure_dream(cli, env, root, record):
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from threading import Thread

    workspace = root / "project"
    home = Path(env["LEVELER_HOME"])
    env = dict(env, LEVELER_CONFIG_DIR=str(home / "configs"))
    scratch = Path(env["TMPDIR"])
    fixture = (scratch / record.pop("fixture_name")).resolve(strict=True)
    require(fixture.parent == scratch, "unexpected release fixture")
    requests = []

    class Endpoint(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            body = self.rfile.read(int(self.headers["Content-Length"]))
            payload = json.loads(body)
            require(payload["tools"][0]["function"]["name"] == "record_memory_consolidations",
                    "unexpected auxiliary request")
            requests.append({"bytes": len(body), "notes": body.count(b"06-Memory/Preferences/")})
            result = json.dumps({"choices": [{"message": {"role": "assistant", "content": None,
                "tool_calls": [{"id": "fixture", "type": "function", "function": {
                    "name": "record_memory_consolidations", "arguments": '{"operations":[]}'}}]},
                "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 100, "completion_tokens": 20}}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(result)))
            self.end_headers()
            self.wfile.write(result)

    with HTTPServer(("127.0.0.1", 0), Endpoint) as server:
        for name in ("models", "providers"):
            (home / "configs" / name).mkdir(parents=True, exist_ok=True)
        (home / "configs/providers/mock.yaml").write_text(
            f"id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:{server.server_port}/v1\n")
        (home / "configs/models/m.yaml").write_text("""
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
""")
        (home / "config.toml").write_text(f"""
default_model = "mock/m"
[memory]
rollout = "active"
[mindspace]
enabled = true
vault_path = {json.dumps(str(fixture / 'vault'))}
state_path = {json.dumps(str(fixture / 'state'))}
space_id = {json.dumps(record['space_id'])}
auto_capture = false
auto_dream = false
""")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            record["dream"] = {"protocol": "loopback", "cli_sha256": sha256(cli), "requests": requests}
            for phase in ("incremental", "unchanged"):
                before = len(requests)
                started = time.monotonic()
                p = subprocess.run([cli, "memory", "dream", "--json"], cwd=workspace, env=env,
                                   timeout=120, capture_output=True, text=True)
                elapsed = 1000 * (time.monotonic() - started)
                require(p.stdout, p.stderr[-1400:])
                result = json.loads(p.stdout)
                record["dream"][phase] = {"wall_ms": elapsed, "exit": p.returncode,
                                           "calls": len(requests) - before, "outcome": result}
                if phase == "incremental":
                    require(p.returncode == 0 and result["ok"] and len(requests) == 1,
                            f"incremental Dream failed: {result}")
                    require(requests[0]["notes"] == 2, "unexpected Dream batch size")
                else:
                    require("no new memory content" in result["message"] and len(requests) == 1,
                            f"unchanged Dream did not skip: {result}")
        finally:
            server.shutdown()
            thread.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=CASES, required=True)
    parser.add_argument("--case", action="append", dest="cases")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    cases = args.cases or CASES[args.suite]
    require(set(cases).issubset(CASES[args.suite]), "unknown case in suite")
    args.output.mkdir(parents=True, exist_ok=True)
    candidate = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    binaries = {}
    if args.suite == "scale":
        binary = build("leveler-mindspace", "msm_release_scale", release=True)
        execute = measure
    elif args.suite == "migration":
        binary = args.binary.resolve(strict=True)
        execute = migrate
    else:
        execute = crash
    failures = 0
    digests = {}
    for case in cases:
        if execute is crash:
            n = int(case[-2:])
            package, test = (("leveler-app", "msm_resilience") if 11 <= n <= 20 or 24 <= n <= 28
                             else ("leveler-mindspace", "msm_vault_resilience"))
            if test not in binaries:
                binaries[test] = (args.binary.resolve(strict=True) if args.binary else
                                  build(package, test, barriers=True))
            binary = binaries[test]
        if binary not in digests:
            digests[binary] = sha256(binary)
        digest = digests[binary]
        record = dict(id=case, candidate=candidate, binary_sha256=digest, status="FAILED",
                      run_id=uuid4().hex)
        start = time.monotonic()
        try:
            # The workspace must be outside system temporary directories.
            # Product capture intentionally refuses ephemeral workspaces.
            fixtures = ROOT / "target/msm-batch/test-homes"
            fixtures.mkdir(parents=True, exist_ok=True)
            require(not fixtures.is_symlink() and fixtures.resolve().is_relative_to(ROOT),
                    "fixture directory escaped target")
            with TemporaryDirectory(prefix="msm-", dir=fixtures) as scratch:
                root = Path(scratch).resolve(strict=True)
                env = isolated(root)
                if args.suite == "scale" and args.binary:
                    env["MSM_SCALE_RETAIN_FOR_DREAM"] = env["TMPDIR"]
                execute(binary, case, root, env, record)
                if args.suite == "migration":
                    portability(root, env, record)
                if args.suite == "scale" and args.binary:
                    measure_dream(args.binary.resolve(strict=True), env, root, record)
            record["status"] = "PASSED"
        except Exception as exc:
            record["error"] = str(exc)
            failures += 1
            print(record["error"], file=sys.stderr, flush=True)
        record["seconds"] = time.monotonic() - start
        out = args.output / f"{case}.json"
        tmp = args.output / f"{case}-{record['run_id']}.tmp"
        tmp.write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n")
        if out.exists():
            out.replace(args.output / f"{case}-{uuid4().hex}.json")
        tmp.replace(out)
        print(f"{case} {record['status']} {record['seconds']:.1f}s", flush=True)
    return int(failures > 0)


if __name__ == "__main__":
    sys.exit(main())
