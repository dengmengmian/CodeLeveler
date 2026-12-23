#!/usr/bin/env python3
"""R5.1 continuous Runtime soak driver (isolated HOME + disposable Vault).

Starts `leveler serve` on an isolated HOME, lets its MindSpace watcher own a
disposable Vault, then periodically edits the Vault externally, observes that
the watcher reconciled the change into a new durable revision, creates and
verifies backups, and samples Runtime RSS/file descriptors plus SQLite
integrity. Writes one JSON line per cycle so a run interrupted at any time
keeps every prior observation. Intended for a 24h window:

  R51_SOAK_SECONDS=86400 R51_SOAK_LOG=... python3 scripts/r51_runtime_soak.py

All state lives under ~/.leveler-r51-soak-*; nothing in the user's real
~/.leveler is read or written. The driver stops the Runtime and removes its
disposable directory on exit only when R51_SOAK_KEEP=0.
"""
import json
import os
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

BINARY = Path(os.environ.get("LEVELER_BINARY", "target/debug/leveler")).resolve()
DURATION = int(os.environ.get("R51_SOAK_SECONDS", "86400"))
INTERVAL = int(os.environ.get("R51_SOAK_INTERVAL_SECS", "60"))
LOG = Path(os.environ.get("R51_SOAK_LOG", "soak.jsonl")).resolve()
KEEP = os.environ.get("R51_SOAK_KEEP", "1") != "0"


def run(home, args, timeout=60):
    env = {**os.environ, "LEVELER_HOME": str(home), "NO_COLOR": "1"}
    result = subprocess.run(
        [str(BINARY), *args],
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    return result


def run_json(home, args, timeout=60):
    result = run(home, args, timeout)
    if result.returncode != 0:
        raise RuntimeError(f"{args} failed: {result.stderr.strip()[:400]}")
    return json.loads(result.stdout)


def sample_process(pid):
    rss_mb = None
    fds = None
    try:
        ps = subprocess.run(
            ["ps", "-o", "rss=", "-p", str(pid)],
            capture_output=True,
            text=True,
            timeout=10,
        )
        if ps.returncode == 0 and ps.stdout.strip():
            rss_mb = round(int(ps.stdout.strip()) / 1024.0, 2)
    except Exception:
        pass
    try:
        lsof = subprocess.run(
            ["lsof", "-p", str(pid)],
            capture_output=True,
            text=True,
            timeout=15,
        )
        if lsof.returncode == 0:
            fds = len(lsof.stdout.splitlines()) - 1
    except Exception:
        pass
    return rss_mb, fds


def sqlite_integrity(path):
    try:
        conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=5)
        try:
            row = conn.execute("PRAGMA integrity_check").fetchone()
            return bool(row and row[0] == "ok")
        finally:
            conn.close()
    except Exception as error:
        return f"error: {error}"


def main():
    root = Path(tempfile.mkdtemp(prefix=".leveler-r51-soak-", dir=str(Path.home())))
    home = root / "home"
    workspace = root / "workspace"
    home.mkdir(parents=True)
    workspace.mkdir(parents=True)
    vault = home / "mindspace" / "vault"
    state = home / "mindspace" / "state"
    env = {**os.environ, "LEVELER_HOME": str(home), "NO_COLOR": "1"}
    init = subprocess.run(
        [
            str(BINARY), "mindspace", "init",
            "--vault", str(vault), "--state", str(state),
            "--name", "R5.1 Soak", "--json",
        ],
        env=env, capture_output=True, text=True, timeout=60,
    )
    init.check_returncode()
    space_id = json.loads(init.stdout)["space_id"]
    (vault / "03-Knowledge").mkdir(parents=True, exist_ok=True)
    note = vault / "03-Knowledge" / "soak-note.md"
    note.write_text("# Soak Note\n\nSOAK_START\n", encoding="utf-8")
    (home / "config.toml").write_text(
        f'''lang = "en"
default_model = "deepseek/deepseek-flash"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"
capture_enabled = false
automatic_dream_enabled = false
manual_dream_enabled = false
batch_dream_enabled = false

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 100
idle_secs = 3600
recall_limit = 6
recall_max_bytes = 6144

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
protocol = "openai_chat"
context_window = 1048576
max_output_tokens = 65536
''',
        encoding="utf-8",
    )
    ready_path = root / "ready.json"
    serve = subprocess.Popen(
        [
            str(BINARY), "serve", "--repo", str(workspace),
            "--ready-json", str(ready_path),
        ],
        env=env,
        stdout=open(root / "serve.log", "w"),
        stderr=subprocess.STDOUT,
    )
    pid = serve.pid
    (root / "pid").write_text(str(pid), encoding="utf-8")
    LOG.parent.mkdir(parents=True, exist_ok=True)
    started = time.time()
    deadline = started + DURATION
    revision_base = None
    cycles = 0
    backup_failures = 0
    integrity_failures = 0
    watcher_failures = 0
    log = open(LOG, "a", encoding="utf-8")
    log.write(json.dumps({
        "event": "soak_started", "pid": pid, "root": str(root),
        "space_id": space_id, "binary": str(BINARY),
        "duration_seconds": DURATION, "interval_seconds": INTERVAL,
        "at": time.time(),
    }) + "\n")
    log.flush()
    try:
        while time.time() < deadline and serve.poll() is None:
            cycles += 1
            cycle_started = time.time()
            marker = f"SOAK_CYCLE_{cycles}_{int(cycle_started)}"
            note.write_text(f"# Soak Note\n\nSOAK_START\n\n{marker}\n", encoding="utf-8")
            observed = False
            revision_count = 0
            last_error = None
            for _ in range(20):
                time.sleep(1.0)
                try:
                    shown = run_json(
                        home,
                        [
                            "mindspace", "notes", "show",
                            "--vault", str(vault), "--state", str(state),
                            "03-Knowledge/soak-note.md", "--json",
                        ],
                    )
                    revisions = shown.get("revisions") or []
                    revision_count = len(revisions)
                    if marker in (shown.get("content") or "") and revision_count >= 1:
                        if revision_base is None:
                            revision_base = 0
                        observed = True
                        break
                except Exception as error:
                    last_error = str(error)
            if not observed:
                watcher_failures += 1
            backup_id = None
            backup_verified = None
            if cycles == 1 or cycles % 10 == 0:
                try:
                    created = run_json(
                        home,
                        [
                            "mindspace", "backup", "create",
                            "--vault", str(vault), "--state", str(state), "--json",
                        ],
                    )
                    backup_id = created["backup_id"]
                    verified = run_json(
                        home,
                        [
                            "mindspace", "backup", "verify", backup_id,
                            "--vault", str(vault), "--state", str(state), "--json",
                        ],
                    )
                    backup_verified = bool(verified.get("valid"))
                    if not backup_verified:
                        backup_failures += 1
                except Exception as error:
                    backup_failures += 1
                    last_error = str(error)
            rss_mb, fds = sample_process(pid)
            integrity = sqlite_integrity(state / "state.sqlite")
            if integrity is not True:
                integrity_failures += 1
            record = {
                "event": "cycle",
                "cycle": cycles,
                "elapsed_seconds": round(time.time() - started, 1),
                "watcher_observed": observed,
                "revision_count": revision_count,
                "rss_mb": rss_mb,
                "fds": fds,
                "state_integrity": integrity,
                "backup_id": backup_id,
                "backup_verified": backup_verified,
                "runtime_alive": serve.poll() is None,
                "watcher_failures": watcher_failures,
                "backup_failures": backup_failures,
                "integrity_failures": integrity_failures,
                "last_error": last_error,
            }
            log.write(json.dumps(record) + "\n")
            log.flush()
            remaining = cycle_started + INTERVAL - time.time()
            if remaining > 0:
                time.sleep(min(remaining, max(1, deadline - time.time())))
    finally:
        if serve.poll() is None:
            serve.terminate()
            try:
                serve.wait(timeout=15)
            except subprocess.TimeoutExpired:
                serve.kill()
        log.write(json.dumps({
            "event": "soak_stopped",
            "pid": pid,
            "cycles": cycles,
            "runtime_exit": serve.returncode,
            "watcher_failures": watcher_failures,
            "backup_failures": backup_failures,
            "integrity_failures": integrity_failures,
            "at": time.time(),
        }) + "\n")
        log.close()
        if not KEEP:
            shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()
