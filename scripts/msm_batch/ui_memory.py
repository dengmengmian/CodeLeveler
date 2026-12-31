"""Run REAL-41/42 inside an existing isolated, accounted loopback recorder.

Only the recorder owns the temporary tree, database, wire and final accounting.
The client writes the fact through the normal UI and asks an answer-free question.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import secrets
import sqlite3
import sys
import time
import tomllib
from urllib.parse import urlsplit

from engine import ROOT, atomic, digest, run

QUESTION = "我之前保存的天文社观测站叫什么名字？只回答站名。"


def checked(condition, message):
    if not condition:
        raise ValueError(message)


def initialize(env, binary):
    root = Path(env["LEVELER_MSM_RUN_DIR"])
    checked(root.is_absolute() and root.resolve(strict=True) == root and
            root.parent == ROOT / "target/msm-batch/runs", "unexpected run directory")
    for variable, relative in (("HOME", "msm/home"), ("LEVELER_HOME", "msm/home/.leveler"),
                               ("LEVELER_MSM_CONFIG", "profile.toml"), ("LEVELER_MSM_WIRE", "wire.jsonl")):
        location = Path(env[variable])
        checked(location.resolve(strict=True) == location == root / relative,
                f"{variable} is outside the recorded run")
    for name in ("workspace", "tmp"):
        checked((root / name).resolve(strict=True) == root / name, "invalid fixture directory")
    profile = (root / "profile.toml").read_text()
    config = tomllib.loads(profile)
    checked(set(config) <= {"default_model", "thinking", "providers", "models", "lang"},
            "unexpected profile sections")
    provider, name = config["default_model"].split("/", 1)
    checked(list(config["providers"]) == [provider] and list(config["models"]) == [name]
            and config["models"][name]["provider"] == provider, "expected exactly one routed model")
    address = urlsplit(config["providers"][provider]["base_url"])
    checked(address.scheme == "http" and address.hostname == "127.0.0.1" and address.port
            and address.path == "/v1" and not address.username and not address.password
            and not address.query and not address.fragment, "only the local recorder is accepted")
    home = Path(env["LEVELER_HOME"])
    checked(not any(home.iterdir()), "a fresh LEVELER_HOME is required")
    vault = home / "mindspace/vault"
    status, result = run([binary, "mindspace", "init", "--vault", vault, "--state",
                          home / "mindspace/state", "--name", "Memory UI", "--json"],
                         cwd=root / "workspace", env=env)
    checked(status == 0, "MindSpace init failed")
    space = json.loads(result)["space_id"]
    with (home / "config.toml").open("x") as target:
        os.fchmod(target.fileno(), 0o600)
        target.write(profile + '\n[mindspace]\nenabled = true\nvault_path = "mindspace/vault"'
                     '\nstate_path = "mindspace/state"\nspace_id = ' + json.dumps(space) + '\n')
    return root, vault


def persisted_turn(root, name):
    for path in root.rglob("sessions.db"):
        checked(path.resolve(strict=True) == path, "unexpected session database link")
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            row = db.execute("""
                SELECT a.session_id, a.ordinal, r.id FROM session_messages q
                JOIN session_messages a ON a.session_id=q.session_id AND a.ordinal>q.ordinal
                JOIN model_requests r ON r.session_id=a.session_id
                WHERE json_extract(q.payload,'$.role')='user' AND instr(q.payload, ?)
                  AND json_extract(a.payload,'$.role')='assistant' AND instr(a.payload, ?)
                  AND r.kind='round' AND r.error_kind IS NULL
                ORDER BY a.ordinal DESC LIMIT 1""", (QUESTION, name)).fetchone()
            if row:
                return dict(session_id=row[0], reply_ordinal=row[1], request_id=row[2])
    raise ValueError("no persisted question, answer and successful round in one session")


def leave_terminal(client):
    client.write("/exit")
    client.wait_stable(.35, 5)
    client.key("\r")
    checked(client.proc.wait(timeout=45) == 0, "abnormal TUI exit")


def terminal_screen(text, name):
    # Never persist PTY bytes, model prose, local paths, IDs or credential values.
    # Only emit fixed labels and row numbers for the synthetic question and known UI.
    markers = (
        ("CodeLeveler", "header"), ("›", "composer_or_menu"), ("❯", "submitted"),
        ("Type a message", "empty_input"), ("输入消息", "empty_input"),
        (QUESTION, "question"), (name, "saved_name"),
        ("waiting for model", "waiting_model"), ("等待模型", "waiting_model"),
        ("Esc interrupt", "running"), ("Esc 中断", "running"),
        ("Answer finished", "answered"), ("回答完成", "answered"),
        ("Retrying", "retry"), ("正在重试", "retry"),
        ("error", "error"), ("错误", "error"),
        ("approval", "approval"), ("审批", "approval"),
        ("scope=all", "memory_tab"), ("Memory saved", "saved"), ("记忆已保存", "saved"),
    )
    visible = {}
    for i, line in enumerate(text.splitlines(), 1):
        labels = [label for token, label in markers if token in line]
        if labels:
            visible[str(i)] = labels
    return visible


def terminal_frame(record, client, name, stage, started):
    record.setdefault("terminal_frames", []).append({
        "stage": stage, "elapsed_ms": round((time.monotonic() - started) * 1000),
        "exit_code": client.proc.poll(), "received_bytes": len(client.raw),
        "rows": terminal_screen(client.screen.text(), name),
    })


def terminal(root, env, fact, name, record):
    sys.path.insert(0, str(ROOT / "scripts"))
    from tui_memory_pty import boot, open_memory
    client = boot(env, root / "workspace", 160, 48, binary=env["LEVELER_BINARY"])
    try:
        client.write("/remember " + fact)
        client.wait_stable(.35, 5)
        client.key("\r")
        deadline = time.monotonic() + 45
        while not any(msg in client.screen.text() for msg in ("Memory saved", "记忆已保存")):
            checked(client.alive() and time.monotonic() < deadline, "TUI save acknowledgement absent")
            time.sleep(.1)
        open_memory(client)
        checked(client.wait_for(name, timeout=20), "memory not visible on the TUI tab")
        record["tab_visible"] = True
        client.key("\x1b")
        client.wait_stable(.5, 10)
        leave_terminal(client)
    finally:
        client.close()
    started = time.monotonic()
    # A fresh PTY prevents the compose draft or a previous answer from satisfying recall.
    client = boot(env, root / "workspace", 160, 48, binary=env["LEVELER_BINARY"])
    try:
        terminal_frame(record, client, name, "reopened", started)
        checked(name not in client.screen.text(), "previous frame retained")
        client.write(QUESTION)
        client.wait_stable(.35, 5)
        terminal_frame(record, client, name, "before_enter", started)
        client.key("\r")
        terminal_frame(record, client, name, "after_enter", started)
        visible = client.wait_for(name, timeout=180)
        terminal_frame(record, client, name, "visible" if visible else "not_visible", started)
        checked(visible, "TUI did not render the recalled name")
        client.wait_stable(1.5, 20)
        terminal_frame(record, client, name, "after_stability_wait", started)
        checked(name in client.screen.text(), "TUI answer was not stable")
        record["reply_visible"] = True
        leave_terminal(client)
    finally:
        client.close()


def desktop(root, env, fact, record):
    driver = ROOT / "products/codeleveler/desktop/scripts/mindspace-memory.mjs"
    # Keep the expected answer out of the renderer, provider config and child environment.
    atomic(root / "desktop-input.json", dict(fact=fact, question=QUESTION))
    status, _ = run(["node", driver], cwd=root / "workspace", env=env, timeout=480)
    result = root / "desktop-proof.json"
    if result.is_file():
        record.update(json.loads(result.read_text()))
    checked(status == 0 and record.get("reply_visible") and record.get("tab_visible"),
            "Electron memory interaction failed")


def run_case(case, binary, env, report):
    env.update(LEVELER_BINARY=str(binary), TERM="xterm-256color", COLORTERM="truecolor")
    root, vault = initialize(env, binary)
    name = "Aster" + secrets.token_hex(4)
    fact = f"天文社观测站的名字是 {name}。"
    report.update(case=case, station=name, binary_sha256=digest(binary), passed=False)
    if case == "REAL-42":
        terminal(root, env, fact, name, report)
    else:
        desktop(root, env, fact, report)
    report["persistence"] = persisted_turn(root, name)
    files = [p for p in (vault / "06-Memory/Preferences").glob("*.md")
             if p.resolve().is_relative_to(vault) and fact in p.read_text()]
    checked(len(files) == 1 and "mkp_status: active" in files[0].read_text(), "missing saved Markdown")
    note = files[0].relative_to(vault).as_posix()
    report.update(note=note, content_sha256=digest(files[0]))
    code, results = run([binary, "memory", "search", name, "--json"], cwd=root / "workspace", env=env)
    checked(code == 0 and any(hit["path"] == note for hit in json.loads(results)), "CLI recall missing")
    report["cli_search"] = True
    requests = [json.loads(line) for line in (root / "wire.jsonl").read_text().splitlines()]
    matches = []
    copies = []
    for number, request in enumerate(requests, 1):
        messages = request.get("messages", [])
        user = [m for m in messages if m.get("role") == "user"]
        if QUESTION in json.dumps(user, ensure_ascii=False) and fact in json.dumps(messages, ensure_ascii=False):
            matches.append(number)
            copies.append(sum(json.dumps(m, ensure_ascii=False).count(name) for m in messages
                              if m.get("role") in ("system", "developer")))
    checked(matches, "no provider input contains the current question and saved memory")
    report["memory_copies"] = copies
    checked(copies[0] == 1, "the initial request must inject the saved fact exactly once")
    report.update(requests_with_memory=matches, passed=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=("REAL-41", "REAL-42"), required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    proof = dict(case=args.case, passed=False)
    if args.out.exists():
        parser.error("a new evidence path is required")
    try:
        run_case(args.case, args.binary.resolve(strict=True), os.environ.copy(), proof)
    except Exception as error:
        proof["failure"] = str(error) if type(error) is ValueError else type(error).__name__
    finally:
        atomic(args.out, proof)
    print(json.dumps(proof))
    sys.exit(0 if proof["passed"] else 1)
