#!/usr/bin/env python3
"""CLI-001 repro: a real `leveler run --push` whose git remote does not exist.

The point is the END of the run, not the tool: a scripted provider makes the
agent edit a tracked file with the real `edit` tool and stop under the normal
completion contract. Everything after that is the product's own git workflow
against a local bare remote (control) or a path that cannot be a remote
(failure).

Nothing here touches a real remote: `origin` is a path under the temp root, and
URL rewriting is disabled so only local transport can happen.

Usage:
    python3 scripts/cli001_repro.py --case control|push-fails|cancel --bin <path>
"""

from __future__ import annotations

import argparse
import http.server
import json
import os
import subprocess
import sys
import signal
import time
import pathlib
import shutil
import tempfile
import threading


class Provider(http.server.BaseHTTPRequestHandler):
    """One tool call, then a final answer. Deterministic and offline."""

    protocol_version = "HTTP/1.1"
    calls = 0
    requests: list[dict] = []

    def log_message(self, *args) -> None:
        return

    def do_POST(self) -> None:
        length = int(self.headers.get("content-length") or 0)
        body = json.loads(self.rfile.read(length) or b"{}")
        type(self).calls += 1
        type(self).requests.append(body)
        messages = body.get("messages") or []
        tool_seen = any(m.get("role") == "tool" for m in messages)

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()

        if not tool_seen:
            args = json.dumps({
                "path": "app.rs",
                "old_text": 'println!("v1");',
                "new_text": 'println!("v2");',
            })
            chunks = [
                {"choices": [{"delta": {"tool_calls": [{
                    "index": 0, "id": "call_1", "type": "function",
                    "function": {"name": "edit", "arguments": args},
                }]}}]},
                {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
            ]
        else:
            chunks = [
                {"choices": [{"delta": {"content": "Changed v1 to v2 in app.rs."}}]},
                {"choices": [{"delta": {}, "finish_reason": "stop"}]},
            ]
        for chunk in chunks:
            self.wfile.write(b"data: " + json.dumps(chunk).encode() + b"\n\n")
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


def git(*args: str, cwd: str) -> str:
    out = subprocess.run(
        ["git", *args], cwd=cwd, capture_output=True, text=True, check=False,
        env={**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"},
    )
    return (out.stdout + out.stderr).strip()


def setup(case: str):
    root = tempfile.mkdtemp(prefix="cli001-")
    home = os.path.join(root, "home")
    repo = os.path.join(root, "repo")
    bare = os.path.join(root, "bare.git")
    missing = os.path.join(root, "no-such-remote-dir")
    for path in (home, repo):
        os.makedirs(path)

    git("init", "-q", cwd=repo)
    git("config", "user.email", "test@example.invalid", cwd=repo)
    git("config", "user.name", "CLI-001 Test", cwd=repo)
    # Only local transport: no rewrite rules, no credential helpers.
    git("config", "protocol.ext.allow", "never", cwd=repo)
    with open(os.path.join(repo, "app.rs"), "w") as fh:
        fh.write('fn main() {\n    println!("v1");\n}\n')
    git("add", "app.rs", cwd=repo)
    git("commit", "-qm", "seed", cwd=repo)
    seed = git("rev-parse", "HEAD", cwd=repo)
    branch = git("rev-parse", "--abbrev-ref", "HEAD", cwd=repo)

    if case in ("control","cancel"):
        os.makedirs(bare)
        git("init", "-q", "--bare", cwd=bare)
        remote = bare
        git("push",bare,"HEAD:refs/heads/base",cwd=repo)
        if seed not in git("show-ref",cwd=bare):
            raise RuntimeError("baseline was not published")
        if case=="cancel":
            hook = pathlib.Path(bare,"hooks","post-receive")
            hook.write_text('#!/bin/sh\ntouch reached\nwhile [ ! -f release ]; do sleep .05; done\n')
            hook.chmod(0o755)
    else:
        # A path that cannot be a git remote: it does not exist.
        remote = missing
    git("remote", "add", "origin", remote, cwd=repo)

    return root, home, repo, remote, seed, branch


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--case", choices=["control", "push-fails", "cancel"], default="control")
    parser.add_argument("--bin", required=True)
    parser.add_argument("--out", default=None)
    args = parser.parse_args()

    # Inherited Git targets and credentials must not enter the fixture.
    search_path = os.environ["PATH"]
    os.environ.clear()
    os.environ.update(PATH=search_path,GIT_CONFIG_NOSYSTEM="1",GIT_CONFIG_GLOBAL="/dev/null",GIT_ALLOW_PROTOCOL="file")
    server = http.server.HTTPServer(("127.0.0.1", 0), Provider)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()

    root, home, repo, remote, seed, branch = setup(args.case)
    with open(os.path.join(home, "config.toml"), "w") as fh:
        fh.write(
            'default_model = "mock/m"\n\n'
            f'[providers.mock]\nprotocol = "openai_chat"\n'
            f'base_url = "http://127.0.0.1:{port}"\n\n'
            '[models."mock/m"]\nprovider = "mock"\nmodel_id = "m"\n'
            "context_window = 20000\nmax_output_tokens = 2000\n"
        )

    env = {
        **os.environ,
        "HOME": home,
        "LEVELER_HOME": home,
        "LEVELER_LOG": "warn",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_SYSTEM": "/dev/null",
        "GIT_AUTHOR_NAME": "CLI-001 Test",
        "GIT_AUTHOR_EMAIL": "test@example.invalid",
        "GIT_COMMITTER_NAME": "CLI-001 Test",
        "GIT_COMMITTER_EMAIL": "test@example.invalid",
    }

    argv = [
        os.path.abspath(args.bin), "--repo", repo, "run", "--output", "jsonl",
        "--permission", "full-access", "--auto-approve",
        "--push", "--",
        "change app.rs println v1 to v2",
    ]
    child = subprocess.Popen(argv, cwd=repo, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    cancellation = None
    try:
        if args.case == "cancel":
            marker = pathlib.Path(remote, "reached")
            deadline = time.monotonic()+40
            while not marker.exists():
                if child.poll() is not None or time.monotonic()>deadline:
                    raise RuntimeError("post-receive was not reached")
                time.sleep(.02)
            cancellation = dict(pid=child.pid, marker="post-receive", signal="SIGINT", time=time.time())
            child.send_signal(signal.SIGINT)
            cancellation["sent"] = True
        stdout, stderr = child.communicate(timeout=45)
    finally:
        if args.case=="cancel":
            pathlib.Path(remote,"release").touch()
        if child.poll() is None:
            child.kill()
            child.wait()
    proc = subprocess.CompletedProcess(argv,child.returncode,stdout,stderr)

    facts = {
        "case": args.case,
        "cancellation":cancellation,
        "remote": remote,
        "seed_head": seed,
        "head_after": git("rev-parse", "HEAD", cwd=repo),
        "head_changed": git("rev-parse", "HEAD", cwd=repo) != seed,
        "log_after": git("log", "--oneline", "-3", cwd=repo),
        "status_after": git("status", "--porcelain", cwd=repo),
        "file_after": open(os.path.join(repo, "app.rs")).read(),
        "exit_code": proc.returncode,
        "stdout_bytes": len(proc.stdout),
        "stderr_tail": proc.stderr.strip().splitlines()[-6:],
    }
    if args.case in ("control","cancel"):
        facts["bare_refs"] = git("show-ref", cwd=remote)

    events = []
    unparsed = []
    for line in proc.stdout.splitlines():
        if not line.strip():
            continue
        try:
            events.append(json.loads(line))
        except json.JSONDecodeError:
            unparsed.append(line)

    facts["jsonl_event_types"] = [e.get("type") for e in events]
    facts["jsonl_unparsed_lines"] = unparsed
    facts["jsonl_tail"] = events[-3:] if events else []
    completed = [e for e in events if e.get("type") == "session_completed"]
    facts["completed_is_last"] = bool(events) and events[-1].get("type") == "session_completed"
    facts["stop_reason"] = completed[0].get("stop_reason") if completed else None
    facts["stdout_raw_tail"] = proc.stdout.splitlines()[-3:]

    shipping = [e for e in events if e.get("type") in ("shipping_completed","shipping_failed")]
    ok = not unparsed and facts["completed_is_last"] and len(completed)==1 and len(shipping)==1 and facts["head_changed"]
    if ok:
        delivery=shipping[0]
        ok = delivery.get("commit_sha")==facts["head_after"] and completed[0].get("exit_code")==proc.returncode
        if args.case=="push-fails":
            ok = ok and proc.returncode==1 and isinstance(delivery.get("error"),str) and delivery["type"]=="shipping_failed"
        else:
            ref = facts["head_after"]+" refs/heads/"+delivery["branch"]
            ok = ok and ref in facts["bare_refs"].splitlines() and delivery.get("pushed") is True
            if args.case=="cancel":
                ok = ok and delivery.get("remote_verified") is True
            else:
                ok = ok and proc.returncode==0
    facts["passed"]=ok
    payload = json.dumps(facts, indent=2, ensure_ascii=False)
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(payload)
    print(payload)
    server.shutdown()
    shutil.rmtree(root)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
