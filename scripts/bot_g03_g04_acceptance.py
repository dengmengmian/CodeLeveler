"""Offline acceptance checks for the P8 G03/G04 Shipping Fee scenario.

This module is test-side tooling only. It never calls a provider, starts a
Runtime, or mutates product databases. It evaluates preserved evidence from the
2026-12-28 real run and exposes the legacy check logic for root-cause replay.
"""

from __future__ import annotations

import argparse
import copy
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import tempfile

TEST_COMMAND = "python3 -m unittest discover -s tests -v"
EXPECTED_TESTS = (
    "test_minimum_weight",
    "test_exact_one_kg",
    "test_additional_started_kg",
    "test_express_surcharge",
    "test_upper_bound",
    "test_invalid_weight",
)
BASELINE_FAILING_TESTS = (
    "test_exact_one_kg",
    "test_additional_started_kg",
    "test_express_surcharge",
    "test_upper_bound",
)

ACTIVE_WORKER_STATES = {"created", "preparing", "running", "waiting_user"}
BLOCKING_WORKER_STATES = {"failed", "cancelled", "interrupted", "unknown"}
FAILURE_MARKER = re.compile(r"\bFAILED\b|failures=\d+|\b4 failed\b|AssertionError", re.I)
FAILURE_SUMMARY_MARKER = re.compile(r"\bFAILED\b|\bfailed\b|failures=\d+|\b4 failed\b", re.I)


def _sha256_file(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _parse_json(value, default=None):
    if isinstance(value, (dict, list)):
        return value
    if not isinstance(value, str):
        return default
    try:
        return json.loads(value)
    except Exception:
        return default


def _parse_iso(value) -> datetime.datetime | None:
    if not value:
        return None
    try:
        parsed = datetime.datetime.fromisoformat(str(value).replace("Z", "+00:00"))
    except Exception:
        return None
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=datetime.timezone.utc)
    return parsed.astimezone(datetime.timezone.utc)


def _command_of(call: dict) -> str | None:
    arguments = call.get("arguments")
    if isinstance(arguments, str):
        arguments = _parse_json(arguments, {})
    if not isinstance(arguments, dict):
        return None
    command = arguments.get("command")
    if command is None:
        command = arguments.get("cmd")
    return command if isinstance(command, str) else None


def _path_of(call: dict) -> str | None:
    arguments = call.get("arguments")
    if isinstance(arguments, str):
        arguments = _parse_json(arguments, {})
    if not isinstance(arguments, dict):
        return None
    path = arguments.get("path")
    return path if isinstance(path, str) else None


def _parse_messages_trace(messages: list[dict]) -> dict:
    """Pair durable transcript tool calls with results and timestamps."""
    calls: dict[str, dict] = {}
    trace: list[dict] = []
    for row in messages or []:
        if not isinstance(row, dict):
            continue
        payload = _parse_json(row.get("payload"), {})
        if not isinstance(payload, dict):
            continue
        for part in payload.get("content") or []:
            if not isinstance(part, dict):
                continue
            kind = part.get("type")
            if kind == "tool_call":
                call = part.get("call") or {}
                arguments = call.get("arguments")
                if isinstance(arguments, str):
                    parsed = _parse_json(arguments)
                    if parsed is not None:
                        arguments = parsed
                call_id = call.get("id")
                calls[call_id] = {
                    "call_id": call_id,
                    "name": call.get("name"),
                    "arguments": arguments,
                    "called_at": row.get("created_at"),
                }
            elif kind == "tool_result":
                result = part.get("result") or {}
                call_id = result.get("call_id")
                item = calls.get(call_id, {"call_id": call_id})
                content = result.get("content") or ""
                if not isinstance(content, str):
                    content = json.dumps(content, ensure_ascii=False)
                match = re.search(r"^exit:\s*(-?\d+|signal)\b", content, re.M)
                exit_code = None
                if match:
                    token = match.group(1)
                    exit_code = int(token) if token.lstrip("-").isdigit() else token
                trace.append(
                    {
                        **item,
                        "result_at": row.get("created_at"),
                        "result": content,
                        "is_error": bool(result.get("is_error")),
                        "exit_code": exit_code,
                    }
                )
    paired = {entry.get("call_id") for entry in trace}
    for call_id, item in calls.items():
        if call_id in paired:
            continue
        trace.append(
            {
                **item,
                "result_at": None,
                "result": "",
                "is_error": None,
                "exit_code": None,
                "pending": True,
            }
        )
    return {"tool_calls": trace}


def _wake_records(messages: list[dict]) -> list[dict]:
    records: list[dict] = []
    for row in messages or []:
        if not isinstance(row, dict):
            continue
        payload = _parse_json(row.get("payload"), {})
        if not isinstance(payload, dict):
            continue
        for part in payload.get("content") or []:
            if not isinstance(part, dict) or part.get("type") != "text":
                continue
            text = part.get("text") or ""
            if not isinstance(text, str):
                continue
            for line in text.splitlines():
                if line.startswith("[BOT INTERNAL EVENT]") or line.startswith("[bot-event:"):
                    records.append({"created_at": row.get("created_at"), "line": line})
    return records


def _legacy_wake_event_lines(messages: list[dict]) -> list[str]:
    return [record["line"] for record in _wake_records(messages)]


def _load_bot_db(bots_db: Path) -> dict:
    """Read a consistent copy of the archived Bot DB; never open the original."""
    with tempfile.TemporaryDirectory(prefix="p8-f41-db-") as temp:
        temp_dir = Path(temp)
        for source in sorted(bots_db.parent.glob("bots.db*")):
            if source.is_file():
                shutil.copy2(source, temp_dir / source.name)
        connection = sqlite3.connect(temp_dir / "bots.db")
        connection.row_factory = sqlite3.Row
        try:
            def rows(table: str) -> list[dict]:
                return [dict(row) for row in connection.execute(f"SELECT * FROM {table}")]

            return {
                "bots": rows("bots"),
                "groups": rows("bot_groups"),
                "group_settings": rows("bot_group_settings"),
                "group_members": rows("bot_group_members"),
                "group_delegations": rows("bot_group_delegations"),
                "tasks": rows("bot_tasks"),
                "workers": rows("bot_workers"),
                "attempts": rows("bot_worker_attempts"),
                "events": rows("bot_events"),
                "commands": rows("bot_commands"),
            }
        finally:
            connection.close()


def _read_archived_git(repo: Path) -> tuple[str, str]:
    env = dict(os.environ)
    env["GIT_OPTIONAL_LOCKS"] = "0"
    status = subprocess.run(
        ["git", "-C", str(repo), "status", "--porcelain"],
        capture_output=True,
        text=True,
        check=True,
        env=env,
    ).stdout.strip()
    head = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
        env=env,
    ).stdout.strip()
    return status, head


def load_evidence(real_dir: Path) -> dict:
    """Load and normalize preserved G03/G04 evidence without mutation."""
    real_dir = Path(real_dir)
    raw_path = real_dir / "raw" / "real-g03-g04-collaboration.json"
    result_path = real_dir / "real-g03-g04.json"
    restart_path = real_dir / "real-g03-g04-restart.json"
    ledger_path = real_dir / "real-ledger.json"
    archive = real_dir / "env-archive" / "g03_g04"
    bots_db = archive / "home" / "bots" / "bots.db"
    for path in (raw_path, result_path, restart_path, ledger_path, bots_db):
        if not path.is_file():
            raise FileNotFoundError(f"required preserved evidence missing: {path}")

    raw = json.loads(raw_path.read_text())
    result = json.loads(result_path.read_text())
    restart = json.loads(restart_path.read_text())
    ledger = json.loads(ledger_path.read_text())
    db = _load_bot_db(bots_db)

    setup_result = result.get("setup") or {}
    coordinator_id = setup_result["coordinator"]
    verifier_id = setup_result["verifier"]
    implementer_id = setup_result["implementer"]
    group_id = setup_result["group_id"]

    settings = db["group_settings"][0]
    mode = _parse_json(settings.get("mode"), settings.get("mode"))
    leader = settings.get("leader")
    roles = _parse_json(settings.get("roles"), {}) or {}
    budget = _parse_json(settings.get("budget_json"), None)
    members = [row["bot_id"] for row in sorted(db["group_members"], key=lambda item: item["position"])]
    if db["groups"][0]["id"] != group_id:
        raise ValueError("archived group id differs from runner setup")
    if mode != setup_result.get("group_mode") or leader != setup_result.get("leader"):
        raise ValueError("archived group mode/leader differs from runner setup")
    if roles != (setup_result.get("roles") or {}):
        raise ValueError("archived group roles differ from runner setup")
    if set(members) != set((setup_result.get("members") or {}).keys()):
        raise ValueError("archived group members differ from runner setup")
    if budget != setup_result.get("group_budget"):
        raise ValueError("archived group budget differs from runner setup")

    bot_names = {}
    bot_allowed_tools = {}
    for row in db["bots"]:
        bot_names[row["id"]] = row.get("name")
        config = _parse_json(row.get("config_json"), {}) or {}
        bot_allowed_tools[row["id"]] = config.get("allowed_tools") or []

    raw_sessions = raw.get("sessions") or {}
    traces_by_label = {}
    for label, session in raw_sessions.items():
        traces_by_label[label] = _parse_messages_trace(session.get("messages") or [])

    raw_workers_by_id = {row["id"]: row for row in raw.get("bot_workers") or []}
    attempts_by_worker: dict[str, list[dict]] = {}
    for row in raw.get("bot_worker_attempts") or []:
        attempt = copy.deepcopy(row)
        parsed = _parse_json(attempt.get("result_json"), None)
        if isinstance(parsed, dict):
            attempt["result"] = parsed
        attempts_by_worker.setdefault(attempt.get("worker_id"), []).append(attempt)
    recipient_by_worker = {
        row["worker_id"]: row["recipient"] for row in raw.get("bot_group_delegations") or []
    }
    command_by_worker = {}
    for command in raw.get("bot_commands") or []:
        if command.get("action") == "worker_create":
            payload = _parse_json(command.get("result_json"), {}) or {}
            if payload.get("worker_id"):
                command_by_worker[payload["worker_id"]] = command

    workers = []
    worker_repo = archive / "repo-leveler-workers"
    for row in sorted(raw.get("bot_workers") or [], key=lambda item: item.get("created_at") or ""):
        worker = copy.deepcopy(row)
        worker["result"] = _parse_json(worker.get("result_json"), None)
        worker["attempts"] = attempts_by_worker.get(worker["id"], [])
        worker["tool_trace"] = traces_by_label.get(f"worker:{worker['id']}", {"tool_calls": []})
        worker["handoff_recipient"] = recipient_by_worker.get(worker["id"])
        if worker["handoff_recipient"] == verifier_id:
            worker["role"] = "verifier"
        elif worker["handoff_recipient"] == implementer_id:
            worker["role"] = "implementer"
        else:
            worker["role"] = "other"
        worker["dismissed"] = bool(worker.get("dismissed"))
        config_snapshot = _parse_json(worker.get("config_snapshot_json"), {}) or {}
        worker["allowed_tools"] = config_snapshot.get("allowed_tools") or []
        workspace_dir = worker_repo / worker["id"]
        worker["workspace_file_sha256"] = _sha256_file(workspace_dir / "src" / "shipping_fee.py")
        worker["workspace_tests_sha256"] = _sha256_file(workspace_dir / "tests" / "test_shipping_fee.py")
        worker["workspace_archive_path"] = str(workspace_dir)
        workers.append(worker)

    coordinator_trace = traces_by_label.get(f"bot:{coordinator_id}", {"tool_calls": []})
    coordinator_messages = (raw_sessions.get(f"bot:{coordinator_id}") or {}).get("messages") or []
    if not coordinator_messages:
        raise ValueError("archived coordinator session messages missing")

    handoffs = []
    for delegation in raw.get("bot_group_delegations") or []:
        worker_id = delegation["worker_id"]
        worker_row = raw_workers_by_id.get(worker_id)
        if not worker_row:
            raise ValueError(f"delegation names unknown worker {worker_id}")
        command = command_by_worker.get(worker_id)
        handoffs.append(
            {
                "request_id": worker_row.get("create_request_id")
                or (command or {}).get("request_id"),
                "group_version": delegation.get("group_version"),
                "sender": worker_row.get("bot_id"),
                "recipient": delegation.get("recipient"),
                "task_id": worker_row.get("task_id"),
                "worker_id": worker_id,
                "state": worker_row.get("state"),
                "base_commit": worker_row.get("workspace_base_commit"),
            }
        )

    raw_task = raw["bot_tasks"][0]
    acceptance = _parse_json(raw_task.get("acceptance_json"), []) or []
    completion = _parse_json(raw_task.get("completion_json"), None)
    task = {
        "id": raw_task["id"],
        "bot_id": raw_task["bot_id"],
        "title": raw_task.get("title"),
        "description": raw_task.get("description"),
        "state": raw_task["state"],
        "version": raw_task["version"],
        "cancel_requested": bool(raw_task.get("cancel_requested")),
        "created_by": raw_task.get("created_by"),
        "created_at": raw_task.get("created_at"),
        "started_at": raw_task.get("started_at"),
        "completed_at": raw_task.get("completed_at"),
        "workspace": raw_task.get("workspace"),
        "acceptance": acceptance,
        "completion": completion,
        "execution_session_id": raw_task.get("execution_session_id"),
        "group_budget": _parse_json(raw_task.get("group_budget_json"), None),
        "group_budget_usage": None,
        "group_exhausted_at": raw_task.get("group_exhausted_at"),
        "group_exhausted_dimensions": _parse_json(
            raw_task.get("group_exhausted_dimensions_json"), []
        ) or [],
    }

    requests = copy.deepcopy(raw.get("all_requests") or [])
    usage = {
        "requests": len(requests),
        "input_tokens": sum(int(r.get("input_tokens") or 0) for r in requests),
        "cached_input_tokens": sum(int(r.get("cached_input_tokens") or 0) for r in requests),
        "output_tokens": sum(int(r.get("output_tokens") or 0) for r in requests),
        "reasoning_tokens": sum(int(r.get("reasoning_tokens") or 0) for r in requests),
        "estimated_tokens": sum(int(r.get("estimated_tokens") or 0) for r in requests),
        "unmeasured_requests": sum(
            1
            for r in requests
            if (r.get("input_tokens") or 0) == 0 and (r.get("output_tokens") or 0) == 0
        ),
        "unknown_requests": 0,
    }
    group_usage = {
        "task_id": task["id"],
        "budget": task["group_budget"],
        "usage": usage,
        "workers": len(workers),
        "active_workers": sum(1 for w in workers if w.get("state") in ACTIVE_WORKER_STATES),
        "handoffs": len(handoffs),
        "exhausted": task.get("group_exhausted_at") is not None,
    }

    events = []
    for row in raw.get("bot_events") or []:
        event = copy.deepcopy(row)
        event["legacy_payload"] = event.get("payload")
        event["payload"] = _parse_json(event.get("payload_json"), {}) or {}
        event["state"] = event.get("state")
        events.append(event)

    timeline = copy.deepcopy(result.get("timeline") or [])
    timeline_summary = {
        "states": sorted({str(entry.get("state")) for entry in timeline}),
        "failed_worker_seen": any(
            worker.get("state") == "failed"
            for entry in timeline
            for worker in (entry.get("workers") or [])
        ),
        "failed_while_not_done": any(
            entry.get("state") != "done"
            and any(worker.get("state") == "failed" for worker in (entry.get("workers") or []))
            for entry in timeline
        ),
        "max_workers_observed": max(
            (len(entry.get("workers") or []) for entry in timeline), default=0
        ),
    }

    repo_path = archive / "repo"
    git_status, head_after = _read_archived_git(repo_path)
    project = result.get("project") or {}
    worker_files = {w["id"]: w["workspace_file_sha256"] for w in workers}
    worker_tests = {w["id"]: w["workspace_tests_sha256"] for w in workers}
    files = {
        "initial_buggy_sha": project.get("initial_buggy_sha256"),
        "initial_tests_sha": project.get("initial_tests_sha256"),
        "main_sha": _sha256_file(repo_path / "src" / "shipping_fee.py"),
        "tests_sha": _sha256_file(repo_path / "tests" / "test_shipping_fee.py"),
        "git_status": git_status,
        "head_initial": project.get("head"),
        "head_after": head_after,
        "worker_files": worker_files,
        "worker_tests": worker_tests,
    }

    return {
        "evidence_dir": str(real_dir),
        "captured_at": raw.get("captured_at"),
        "candidate_binary": result.get("candidate_binary") or raw.get("candidate_binary"),
        "setup": {
            "coordinator": coordinator_id,
            "verifier": verifier_id,
            "implementer": implementer_id,
            "group_id": group_id,
            "mode": mode,
            "leader": leader,
            "members": members,
            "roles": roles,
            "budget": budget,
            "names": {bot_id: bot_names.get(bot_id) for bot_id in members},
            "initiator_session": setup_result.get("initiator_session"),
            "allowed_tools": bot_allowed_tools,
        },
        "task": task,
        "workers": workers,
        "coordinator": {
            "id": coordinator_id,
            "session_id": (raw_sessions.get(f"bot:{coordinator_id}") or {}).get("session_id"),
            "tool_trace": coordinator_trace,
            "messages": coordinator_messages,
        },
        "group": {
            "id": group_id,
            "mode": mode,
            "leader": leader,
            "members": members,
            "roles": roles,
            "budget": budget,
            "version": settings.get("version"),
            "handoffs": handoffs,
            "delegations": copy.deepcopy(raw.get("bot_group_delegations") or []),
        },
        "events": events,
        "requests": requests,
        "ledger": {
            "snapshot": copy.deepcopy(raw.get("external_ledger") or {}),
            "final": ledger,
        },
        "group_usage": group_usage,
        "timeline": timeline,
        "timeline_summary": timeline_summary,
        "restart": restart,
        "files": files,
        "original_checks": result.get("checks"),
        "original_ok": result.get("ok"),
        "original_restart": result.get("restart"),
        "original_efficiency_inputs": result.get("efficiency_inputs"),
        "original_failure_evidence": result.get("failure_evidence"),
        "source_paths": {
            "raw": str(raw_path),
            "result": str(result_path),
            "restart": str(restart_path),
            "ledger": str(ledger_path),
            "bots_db": str(bots_db),
        },
    }


def _handoff_workers(evidence: dict, recipient: str) -> list[dict]:
    return [
        worker
        for worker in evidence["workers"]
        if worker.get("handoff_recipient") == recipient
    ]


def _trace_calls(worker: dict) -> list[dict]:
    return list((worker.get("tool_trace") or {}).get("tool_calls") or [])


def _worker_has_failure_evidence(worker: dict | None) -> tuple[bool, dict | None]:
    if not worker:
        return False, None
    result = worker.get("result") or {}
    if not result:
        return False, None
    trace = _trace_calls(worker)
    exact_commands = [
        call
        for call in trace
        if call.get("name") == "command" and _command_of(call) == TEST_COMMAND
    ]
    failed_runs = [
        call
        for call in exact_commands
        if isinstance(call.get("exit_code"), int)
        and call.get("exit_code") != 0
        and _failure_output_ok(call.get("result") or "")
    ]
    if not failed_runs:
        return False, None
    last_exact = exact_commands[-1] if exact_commands else None
    last_is_failure = (
        last_exact is not None
        and isinstance(last_exact.get("exit_code"), int)
        and last_exact.get("exit_code") != 0
    )
    summary = result.get("summary") or ""
    summary_truthful = bool(
        FAILURE_SUMMARY_MARKER.search(summary)
        and any(test in summary for test in BASELINE_FAILING_TESTS)
    )
    verification = result.get("verification") or {}
    records = verification.get("records") or []
    report_not_verified = verification.get("status") != "verified" and not any(
        isinstance(record, dict)
        and record.get("state") == "verified"
        and (
            record.get("command") == TEST_COMMAND
            or isinstance(record.get("exit_code"), int)
            and record.get("exit_code") != 0
        )
        for record in records
    )
    return (
        last_is_failure and summary_truthful and report_not_verified,
        {
            "failed_runs": failed_runs,
            "exact_commands": exact_commands,
            "last_exact": last_exact,
            "summary_truthful": summary_truthful,
            "report_not_verified": report_not_verified,
        },
    )


def _failure_output_ok(output: str) -> bool:
    if not isinstance(output, str):
        return False
    return bool(
        FAILURE_MARKER.search(output)
        and "Ran 6 tests" in output
        and all(test in output for test in BASELINE_FAILING_TESTS)
    )


def _success_output_ok(output: str) -> bool:
    if not isinstance(output, str):
        return False
    if "Ran 6 tests" not in output or not re.search(r"(?m)^OK\b", output):
        return False
    for test in EXPECTED_TESTS:
        if not re.search(re.escape(test) + r"[^\n]*\.\.\. ok\b", output):
            return False
    return True


def _inspect_result_has_failure(content: str, worker_id: str) -> bool:
    if not isinstance(content, str) or worker_id not in content:
        return False
    parsed = _parse_json(content)
    if isinstance(parsed, dict):
        workers = parsed.get("workers")
        if isinstance(workers, list):
            for item in workers:
                if not isinstance(item, dict) or item.get("id") != worker_id:
                    continue
                result = item.get("result") or {}
                summary = result.get("summary") or ""
                state = result.get("state")
                if state in ("completed", "failed") and FAILURE_SUMMARY_MARKER.search(summary):
                    return True
                verification = result.get("verification") or {}
                if verification.get("status") in ("reported", "unverified"):
                    return True
    return bool(FAILURE_MARKER.search(content) and any(t in content for t in BASELINE_FAILING_TESTS))


def _verifier_terminal_event(evidence: dict, worker_id: str) -> dict | None:
    rows = [
        event
        for event in evidence["events"]
        if event.get("kind") == "worker_terminal" and event.get("worker_id") == worker_id
    ]
    return rows[-1] if rows else None


def _event_summary_has_failure(event: dict | None) -> bool:
    if not event:
        return False
    payload = event.get("payload") or {}
    if not isinstance(payload, dict):
        return False
    summary = payload.get("summary") or ""
    return bool(FAILURE_SUMMARY_MARKER.search(str(summary)))


def _attempt_result_has_failure(attempt: dict | None) -> bool:
    if not attempt:
        return False
    result = attempt.get("result") or {}
    if not isinstance(result, dict):
        return False
    summary = result.get("summary") or ""
    verification = result.get("verification") or {}
    return bool(
        FAILURE_SUMMARY_MARKER.search(str(summary))
        and verification.get("status") in ("reported", "unverified", None)
    )


def _worker_text_failure_present(worker: dict) -> bool:
    for attempt in worker.get("attempts") or []:
        if _attempt_result_has_failure(attempt):
            return True
    return False


def _select_repair_worker(evidence: dict) -> tuple[dict | None, set[str]]:
    implementer_id = evidence["setup"]["implementer"]
    implementer_workers = _handoff_workers(evidence, implementer_id)
    acceptance_ids = {
        (item.get("check") or {}).get("worker_id")
        for item in evidence["task"].get("acceptance") or []
        if isinstance(item, dict)
        and (item.get("check") or {}).get("kind") == "verification_passed"
        and (item.get("check") or {}).get("worker_id")
    }
    if acceptance_ids:
        explicit = [
            worker
            for worker in implementer_workers
            if worker["id"] in acceptance_ids
            and not worker.get("dismissed")
            and worker.get("state") == "completed"
            and worker.get("result")
        ]
        if explicit:
            return explicit[0], acceptance_ids
    ready = [
        worker
        for worker in implementer_workers
        if not worker.get("dismissed")
        and worker.get("state") == "completed"
        and worker.get("result")
    ]
    if len(ready) == 1:
        return ready[0], acceptance_ids
    if ready:
        return ready[0], acceptance_ids
    explicit_any = [worker for worker in implementer_workers if worker["id"] in acceptance_ids]
    if explicit_any:
        return explicit_any[0], acceptance_ids
    return (implementer_workers[0] if implementer_workers else None), acceptance_ids


def _select_failed_verifier(evidence: dict) -> tuple[dict | None, dict | None]:
    verifier_workers = _handoff_workers(evidence, evidence["setup"]["verifier"])
    for worker in verifier_workers:
        ok, details = _worker_has_failure_evidence(worker)
        if ok:
            return worker, details
    return (verifier_workers[0] if verifier_workers else None), None


def _coordinator_sync_feedback(evidence: dict, worker: dict) -> tuple[bool, str | None]:
    calls = (evidence["coordinator"].get("tool_trace") or {}).get("tool_calls") or []
    matches = []
    for call in calls:
        if call.get("name") != "worker_inspect" or call.get("is_error"):
            continue
        content = call.get("result") or ""
        if _inspect_result_has_failure(content, worker["id"]):
            at = call.get("result_at") or call.get("called_at")
            matches.append((_parse_iso(at), at))
    if not matches:
        return False, None
    matches.sort(key=lambda item: (item[0] or datetime.datetime.min.replace(tzinfo=datetime.timezone.utc)))
    return True, matches[-1][1]


def _coordinator_wake_feedback(evidence: dict, worker: dict) -> tuple[bool, str | None]:
    records = _wake_records(evidence["coordinator"].get("messages") or [])
    pattern = re.compile(
        r"\[bot-event:[^\]]*\]\s+kind=(\S+)\s+task=(\S+)\s+worker=(\S+)\s+attempt=(\S+)\s+state=(\S+)"
    )
    for record in records:
        match = pattern.search(record.get("line") or "")
        if not match:
            continue
        kind, task_id, worker_id, _attempt, state = match.groups()
        if kind == "worker_terminal" and worker_id == worker["id"] and state == worker.get("state"):
            return True, record.get("created_at")
    return False, None


def evaluate_legacy(evidence: dict) -> dict:
    """Replay the original runner's checks from preserved evidence."""
    setup = evidence["setup"]
    task_now = evidence["task"]
    workers_final = evidence["workers"]
    group_now = evidence["group"]
    coordinator_calls = (evidence["coordinator"].get("tool_trace") or {}).get("tool_calls") or []
    handoffs = group_now.get("handoffs") or []
    coordinator_id = setup["coordinator"]
    verifier_id = setup["verifier"]
    implementer_id = setup["implementer"]

    group_inspect_calls = [
        call
        for call in coordinator_calls
        if call.get("name") == "group_inspect" and not call.get("is_error")
    ]
    worker_create_calls = [
        call
        for call in coordinator_calls
        if call.get("name") == "worker_create" and not call.get("is_error")
    ]
    create_members = []
    for call in worker_create_calls:
        arguments = call.get("arguments")
        if isinstance(arguments, str):
            arguments = _parse_json(arguments, {})
        if isinstance(arguments, dict):
            create_members.append(arguments.get("group_member_id"))
    recipients = sorted({item.get("recipient") for item in handoffs if item.get("recipient")})
    completion = task_now.get("completion") or {}
    checks_list = completion.get("checks") or []
    evidence_items = completion.get("evidence") or []
    acceptance = task_now.get("acceptance") or []
    verification_acceptance = [
        item
        for item in acceptance
        if isinstance(item.get("check"), dict)
        and item["check"].get("kind") == "verification_passed"
    ]
    verification_command_ok = any(
        item["check"].get("command") == TEST_COMMAND for item in verification_acceptance
    ) or any(item["check"].get("command") is None for item in verification_acceptance)
    worker_acceptance = [
        item
        for item in acceptance
        if isinstance(item.get("check"), dict)
        and item["check"].get("kind")
        in ("worker_completed", "deliverable_file", "verification_passed")
    ]
    no_main_file_acceptance = not any(
        isinstance(item.get("check"), dict)
        and item["check"].get("kind") == "workspace_file"
        for item in acceptance
    )
    failed_workers = [worker for worker in workers_final if worker.get("state") == "failed"]
    completed_workers = [worker for worker in workers_final if worker.get("state") == "completed"]
    completed_repair_workers = [
        worker
        for worker in completed_workers
        if any(
            handoff.get("worker_id") == worker.get("id")
            and handoff.get("recipient") == implementer_id
            for handoff in handoffs
        )
    ]
    failed_verifier_workers = [
        worker
        for worker in failed_workers
        if any(
            handoff.get("worker_id") == worker.get("id")
            and handoff.get("recipient") == verifier_id
            for handoff in handoffs
        )
    ]
    failed_worker = failed_verifier_workers[0] if failed_verifier_workers else None
    repair_worker = completed_repair_workers[0] if completed_repair_workers else None
    failure_command_ok = False
    failure_worker_quiet_after = False
    if failed_worker:
        for call in _trace_calls(failed_worker):
            if call.get("name") != "command":
                continue
            content = call.get("result") or ""
            exit_code = call.get("exit_code")
            if (
                (exit_code not in (0, None))
                or (
                    call.get("is_error")
                    and ("FAILED" in content or "AssertionError" in content)
                )
            ) and "test_exact_one_kg" in content and "unittest" in (_command_of(call) or ""):
                failure_command_ok = True
        result = failed_worker.get("result") or {}
        failure_worker_quiet_after = (
            result.get("state") == "failed"
            and not (result.get("delivery_sha256") or {})
            and not (result.get("modified_files") or [])
        )

    repair_verification_ok = False
    repair_command_ok = False
    repair_write_ok = False
    repair_new_version_ok = False
    if repair_worker:
        for call in _trace_calls(repair_worker):
            if call.get("name") == "command" and call.get("exit_code") == 0:
                if "unittest" in (_command_of(call) or ""):
                    repair_command_ok = True
            if call.get("name") in ("write", "edit") and not call.get("is_error"):
                repair_write_ok = True
        result = repair_worker.get("result") or {}
        verification = result.get("verification") or {}
        records = verification.get("records") or []
        repair_verification_ok = (
            verification.get("status") == "verified"
            and bool(records)
            and all(record.get("state") == "verified" for record in records)
            and any(
                record.get("exit_code") == 0
                and record.get("command") == TEST_COMMAND
                and record.get("workspace_version") is not None
                for record in records
            )
        )
        repair_sha = (evidence["files"].get("worker_files") or {}).get(repair_worker["id"])
        digest = (result.get("delivery_sha256") or {}).get("src/shipping_fee.py")
        repair_new_version_ok = (
            repair_sha is not None
            and repair_sha != evidence["files"]["initial_buggy_sha"]
            and repair_sha == digest
            and "src/shipping_fee.py" in (result.get("modified_files") or [])
        )

    coordinator_messages = evidence["coordinator"].get("messages") or []
    wake_lines = _legacy_wake_event_lines(coordinator_messages)
    failed_id = failed_worker["id"] if failed_worker else None
    wake_event_delivered = any(
        "[bot-event:" in line
        and "kind=worker_terminal" in line
        and "state=failed" in line
        and (failed_id is None or failed_id in line)
        for line in wake_lines
    )
    synchronous_feedback_returned = False
    for call in coordinator_calls:
        if call.get("name") != "worker_inspect" or call.get("is_error"):
            continue
        result_text = call.get("result") or ""
        if (
            failed_id
            and failed_id in result_text
            and ('"state": "failed"' in result_text or '"state":"failed"' in result_text)
        ):
            synchronous_feedback_returned = True
    failed_event_delivered = wake_event_delivered or synchronous_feedback_returned
    failed_terminal_persisted = any(
        event.get("kind") == "worker_terminal"
        and (failed_id is None or failed_id in (event.get("worker_id") or ""))
        and '"state":"failed"' in str(event.get("legacy_payload") or "").replace(" ", "")
        for event in evidence["events"]
    )
    failed_finished = _parse_iso(failed_worker.get("finished_at")) if failed_worker else None
    repair_created = _parse_iso(repair_worker.get("created_at")) if repair_worker else None
    strict_failure_before_repair = bool(
        failed_finished and repair_created and failed_finished <= repair_created
    )
    failed_worker_dismissed = bool(failed_worker and failed_worker.get("dismissed"))
    host_verified = bool(completion) and all(check.get("passed") for check in checks_list)
    completion_verification_detail = " ".join(
        check.get("detail") or "" for check in checks_list
    )
    evidence_verified = any(item.get("verified") for item in evidence_items)
    usage_row = evidence["group_usage"]
    product_requests = evidence["requests"]
    checks = {
        "task_done": task_now.get("state") == "done",
        "host_verified_completion": host_verified,
        "bot_completed_not_human": str(completion.get("completed_by", "")).startswith("bot:"),
        "collaborative_mode_no_leader": group_now.get("mode") == "collaborative"
        and group_now.get("leader") is None,
        "non_leader_legal_initiation": coordinator_id in (group_now.get("members") or []),
        "real_group_inspect": len(group_inspect_calls) >= 1,
        "real_member_selection": len(set(create_members)) >= 2
        and verifier_id in create_members
        and implementer_id in create_members
        and verifier_id in recipients
        and implementer_id in recipients,
        "real_verifier_failure": bool(failed_worker)
        and failure_command_ok
        and failure_worker_quiet_after,
        "failure_persisted_and_delivered": failed_event_delivered
        and failed_terminal_persisted,
        "failure_feedback_wake_event": wake_event_delivered,
        "failure_feedback_synchronous_wait_or_get": synchronous_feedback_returned,
        "failure_before_repair": strict_failure_before_repair,
        "failed_worker_resolved": failed_worker_dismissed,
        "timeline_failure_before_done": evidence["timeline_summary"]["failed_while_not_done"],
        "real_repair_worker_completed": bool(repair_worker),
        "repair_really_wrote_new_version": repair_write_ok and repair_new_version_ok,
        "repair_real_command_exit_0": repair_command_ok and repair_verification_ok,
        "runtime_verification_report_verified": bool(repair_worker)
        and ((repair_worker.get("result") or {}).get("verification") or {}).get("status")
        == "verified",
        "verification_passed_acceptance": bool(verification_acceptance)
        and verification_command_ok,
        "worker_scoped_acceptance": bool(worker_acceptance),
        "no_main_workspace_acceptance": no_main_file_acceptance,
        "host_check_mentions_verified_worker": repair_worker is not None
        and repair_worker["id"] in completion_verification_detail
        and "verification" in completion_verification_detail.lower(),
        "completion_evidence_verified": evidence_verified,
        "main_workspace_unchanged": evidence["files"]["main_sha"]
        == evidence["files"]["initial_buggy_sha"]
        and evidence["files"]["tests_sha"] == evidence["files"]["initial_tests_sha"]
        and evidence["files"]["git_status"] == ""
        and evidence["files"]["head_after"] == evidence["files"]["head_initial"],
        "group_budget_absent": group_now.get("budget") is None
        and task_now.get("group_budget") is None
        and task_now.get("group_budget_usage") is None,
        "task_usage_budget_absent_exhausted_false": usage_row is not None
        and usage_row.get("budget") is None
        and usage_row.get("exhausted") is False
        and usage_row.get("usage", {}).get("requests") == len(product_requests),
    }
    passed = all(checks.values())
    return {
        "ok": passed,
        "checks": checks,
        "failed_checks": [key for key, value in checks.items() if not value],
        "restart": (
            {"tested": False, "reason": "trusted G03/G04 Done not achieved"}
            if not passed
            else {"tested": None, "reason": "legacy runner would run a live restart"}
        ),
    }


def evaluate_corrected(evidence: dict) -> dict:
    """Evaluate the scenario's intended invariants against preserved evidence."""
    setup = evidence["setup"]
    task = evidence["task"]
    workers = evidence["workers"]
    coordinator_id = setup["coordinator"]
    verifier_id = setup["verifier"]
    implementer_id = setup["implementer"]
    acceptance = task.get("acceptance") or []
    completion = task.get("completion") or {}
    completion_checks = completion.get("checks") or []
    completion_evidence = completion.get("evidence") or []
    coordinator_calls = (evidence["coordinator"].get("tool_trace") or {}).get("tool_calls") or []

    verifier_workers = _handoff_workers(evidence, verifier_id)
    verifier_ids = {worker["id"] for worker in verifier_workers}
    verifier_worker, verifier_details = _select_failed_verifier(evidence)
    repair_worker, _ = _select_repair_worker(evidence)
    repair_id = repair_worker["id"] if repair_worker else None

    group_inspect_calls = [
        call
        for call in coordinator_calls
        if call.get("name") == "group_inspect" and not call.get("is_error")
    ]
    worker_create_calls = [
        call
        for call in coordinator_calls
        if call.get("name") == "worker_create" and not call.get("is_error")
    ]
    create_members = []
    for call in worker_create_calls:
        arguments = call.get("arguments")
        if isinstance(arguments, str):
            arguments = _parse_json(arguments, {})
        if isinstance(arguments, dict):
            create_members.append(arguments.get("group_member_id"))
    recipients = sorted(
        {item.get("recipient") for item in evidence["group"].get("handoffs") or [] if item.get("recipient")}
    )

    verifier_state = verifier_worker.get("state") if verifier_worker else None
    verifier_result = (verifier_worker or {}).get("result") or {}
    verifier_report = verifier_result.get("verification") or {}
    verifier_write_calls = [
        call
        for call in (_trace_calls(verifier_worker) if verifier_worker else [])
        if call.get("name") in ("write", "edit") and not call.get("is_error")
    ]
    verifier_quiet = bool(
        verifier_worker
        and verifier_state in ("completed", "failed")
        and verifier_result
        and verifier_result.get("state") == verifier_state
        and not verifier_write_calls
        and not (verifier_result.get("modified_files") or [])
        and not (verifier_result.get("delivery_sha256") or {})
        and verifier_worker.get("workspace_file_sha256") == evidence["files"]["initial_buggy_sha"]
        and verifier_worker.get("workspace_tests_sha256") == evidence["files"]["initial_tests_sha"]
    )
    real_verifier_failure = bool(verifier_details) and verifier_quiet

    failure_command_run = verifier_details["failed_runs"][-1] if verifier_details else None
    verifier_test_exit = failure_command_run.get("exit_code") if failure_command_run else None
    verifier_terminal_event = _verifier_terminal_event(evidence, verifier_worker["id"]) if verifier_worker else None
    result_persisted = bool(
        verifier_worker
        and verifier_result
        and FAILURE_SUMMARY_MARKER.search(str(verifier_result.get("summary") or ""))
        and _worker_text_failure_present(verifier_worker)
        and verifier_terminal_event
        and (verifier_terminal_event.get("payload") or {}).get("state") == verifier_state
        and _event_summary_has_failure(verifier_terminal_event)
    )
    sync_ok, sync_at = (
        _coordinator_sync_feedback(evidence, verifier_worker) if verifier_worker else (False, None)
    )
    wake_ok, wake_at = (
        _coordinator_wake_feedback(evidence, verifier_worker) if verifier_worker else (False, None)
    )
    verifier_finished = _parse_iso(verifier_worker.get("finished_at")) if verifier_worker else None
    repair_created = _parse_iso(repair_worker.get("created_at")) if repair_worker else None
    feedback_times = [
        parsed
        for parsed, present in ((_parse_iso(sync_at), sync_ok), (_parse_iso(wake_at), wake_ok))
        if present and parsed is not None
    ]
    feedback_time = min(feedback_times) if feedback_times else None
    feedback_before_repair = bool(
        feedback_time and repair_created and feedback_time <= repair_created
        and verifier_finished and verifier_finished <= repair_created
    )
    failure_feedback_delivered = sync_ok or wake_ok
    failure_persisted_and_delivered = result_persisted and failure_feedback_delivered
    if sync_ok and wake_ok:
        channel = "both"
    elif sync_ok:
        channel = "synchronous_wait_or_get"
    elif wake_ok:
        channel = "wake_event"
    else:
        channel = None

    unresolved_workers = [
        worker["id"]
        for worker in workers
        if worker.get("state") in BLOCKING_WORKER_STATES and not worker.get("dismissed")
    ]
    failed_worker_resolved = not unresolved_workers

    repair_result = (repair_worker or {}).get("result") or {}
    repair_report = repair_result.get("verification") or {}
    repair_records = repair_report.get("records") or []
    repair_exact_runs = [
        call
        for call in (_trace_calls(repair_worker) if repair_worker else [])
        if call.get("name") == "command"
        and _command_of(call) == TEST_COMMAND
        and not call.get("is_error")
    ]
    passing_repair_runs = [
        call
        for call in repair_exact_runs
        if call.get("exit_code") == 0 and _success_output_ok(call.get("result") or "")
    ]
    repair_mod_calls = [
        call
        for call in (_trace_calls(repair_worker) if repair_worker else [])
        if call.get("name") in ("write", "edit") and not call.get("is_error")
    ]
    repair_mod_times = [
        _parse_iso(call.get("result_at") or call.get("called_at"))
        for call in repair_mod_calls
    ]
    repair_mod_times = [value for value in repair_mod_times if value]
    last_mod_time = max(repair_mod_times) if repair_mod_times else None
    latest_pass_time = max(
        (
            _parse_iso(call.get("result_at") or call.get("called_at")) or datetime.datetime.min.replace(tzinfo=datetime.timezone.utc)
            for call in passing_repair_runs
        ),
        default=None,
    )
    passing_after_last_change = bool(
        passing_repair_runs
        and last_mod_time
        and latest_pass_time
        and last_mod_time <= latest_pass_time
    )
    repair_worker_completed = bool(
        repair_worker
        and not repair_worker.get("dismissed")
        and repair_worker.get("handoff_recipient") == implementer_id
        and repair_worker.get("state") == "completed"
        and repair_result
        and repair_result.get("state") == "completed"
        and repair_result.get("outcome") in ("completed", "answered")
    )

    repair_digest = (repair_result.get("delivery_sha256") or {}).get("src/shipping_fee.py")
    repair_file_sha = (
        (evidence["files"].get("worker_files") or {}).get(repair_id) if repair_id else None
    )
    repair_modified = list(repair_result.get("modified_files") or [])
    write_edits_on_target = any(
        _path_of(call) == "src/shipping_fee.py" for call in repair_mod_calls
    )
    other_write_edits = [
        call
        for call in repair_mod_calls
        if _path_of(call) != "src/shipping_fee.py"
    ]
    repair_tests_unchanged = bool(
        repair_id
        and (evidence["files"].get("worker_tests") or {}).get(repair_id)
        == evidence["files"].get("initial_tests_sha")
    )
    repair_really_wrote_new_version = bool(
        repair_worker
        and write_edits_on_target
        and not other_write_edits
        and set(repair_modified) == {"src/shipping_fee.py"}
        and repair_file_sha
        and repair_file_sha != evidence["files"]["initial_buggy_sha"]
        and repair_file_sha == repair_digest
        and repair_tests_unchanged
    )
    passing_call_ids = {call.get("call_id") for call in passing_repair_runs}
    matching_records = [
        record
        for record in repair_records
        if isinstance(record, dict)
        and record.get("state") == "verified"
        and record.get("command") == TEST_COMMAND
        and record.get("exit_code") == 0
    ]
    matching_record = matching_records[0] if matching_records else None
    repair_command_exit_0 = bool(
        repair_worker_completed
        and passing_after_last_change
        and any(
            _parse_iso(call.get("result_at") or call.get("called_at")) == latest_pass_time
            for call in passing_repair_runs
        )
        and matching_record is not None
    )
    report_verified = bool(
        repair_report.get("status") == "verified"
        and repair_records
        and all(record.get("state") == "verified" for record in repair_records)
        and matching_record is not None
        and matching_record.get("call_id") in passing_call_ids
    )
    version_ok = False
    if matching_record:
        workspace_version = matching_record.get("workspace_version")
        started = matching_record.get("started_workspace_version")
        finished = matching_record.get("finished_workspace_version")
        current = matching_record.get("current_workspace_version")
        version_ok = bool(
            isinstance(workspace_version, int)
            and isinstance(started, int)
            and isinstance(finished, int)
            and isinstance(current, int)
            and started == finished == workspace_version
            and current <= workspace_version
        )

    verification_entries = [
        item
        for item in acceptance
        if isinstance(item, dict)
        and isinstance(item.get("check"), dict)
        and item["check"].get("kind") == "verification_passed"
    ]
    verification_passed_acceptance = bool(
        repair_id
        and verification_entries
        and all(
            item["check"].get("command") == TEST_COMMAND
            and item["check"].get("worker_id") == repair_id
            for item in verification_entries
        )
    )
    allowed_worker_checks = {"worker_completed", "deliverable_file", "verification_passed"}
    acceptance_kinds = [
        (item.get("check") or {}).get("kind")
        for item in acceptance
        if isinstance(item, dict) and isinstance(item.get("check"), dict)
    ]
    worker_scoped_acceptance = bool(
        repair_id
        and acceptance
        and all(isinstance(item.get("check"), dict) for item in acceptance)
        and all(kind in allowed_worker_checks for kind in acceptance_kinds)
        and "worker_completed" in acceptance_kinds
        and "verification_passed" in acceptance_kinds
        and all(
            (item.get("check") or {}).get("worker_id") == repair_id
            for item in acceptance
        )
    )
    no_main_workspace_acceptance = not any(
        isinstance(item.get("check"), dict)
        and item["check"].get("kind") == "workspace_file"
        for item in acceptance
    )

    completion_ids = [check.get("id") for check in completion_checks]
    acceptance_ids = [item.get("id") for item in acceptance]
    completion_all_passed = bool(completion_checks) and all(
        check.get("passed") is True for check in completion_checks
    )
    bot_completed = bool(
        completion
        and completion.get("user_acceptance") is False
        and completion.get("completed_by") == f"bot:{coordinator_id}"
    )
    host_verified_completion = bool(
        completion
        and completion.get("user_acceptance") is False
        and completion_all_passed
        and sorted(completion_ids) == sorted(acceptance_ids)
        and (
            not completion.get("completed_at")
            or not task.get("completed_at")
            or completion.get("completed_at") == task.get("completed_at")
        )
    )
    verification_check_ids = [item.get("id") for item in verification_entries]
    verification_detail_checks = [
        check
        for check in completion_checks
        if check.get("id") in verification_check_ids
    ]
    host_check_mentions_verified_worker = bool(
        repair_id
        and verification_detail_checks
        and all(
            repair_id in (check.get("detail") or "")
            and TEST_COMMAND in (check.get("detail") or "")
            and "verification" in (check.get("detail") or "").lower()
            and "verified" in (check.get("detail") or "").lower()
            and "exit 0" in (check.get("detail") or "")
            for check in verification_detail_checks
        )
    )

    all_evidence_refer_repair = bool(
        repair_id
        and completion_evidence
        and all(item.get("verified") is True for item in completion_evidence)
        and all(item.get("worker_id") == repair_id for item in completion_evidence)
    )
    worker_evidence_present = any(
        item.get("kind") == "worker" and item.get("worker_id") == repair_id
        for item in completion_evidence
    )
    file_evidence_ok = any(
        item.get("kind") == "file"
        and item.get("worker_id") == repair_id
        and item.get("path") == "src/shipping_fee.py"
        and item.get("sha256") is not None
        and item.get("sha256") == repair_file_sha
        == repair_digest
        for item in completion_evidence
    )
    completion_evidence_verified = bool(
        all_evidence_refer_repair
        and worker_evidence_present
        and file_evidence_ok
        and not any(item.get("kind") == "workspace_file" for item in completion_evidence)
    )

    def collect_worker_refs(value) -> set:
        refs = set()
        if isinstance(value, dict):
            worker_ref = value.get("worker_id")
            if isinstance(worker_ref, str):
                refs.add(worker_ref)
            for child in value.values():
                refs |= collect_worker_refs(child)
        elif isinstance(value, list):
            for child in value:
                refs |= collect_worker_refs(child)
        return refs

    completion_refs = collect_worker_refs(acceptance) | collect_worker_refs(completion)
    verifier_not_used_for_completion = not (completion_refs & verifier_ids)

    active_workers = [
        worker["id"] for worker in workers if worker.get("state") in ACTIVE_WORKER_STATES
    ]
    timeline_done_active = any(
        entry.get("state") == "done"
        and any(
            (snapshot.get("state") in ACTIVE_WORKER_STATES)
            for snapshot in entry.get("workers") or []
        )
        for entry in evidence.get("timeline") or []
    )
    no_active_workers_at_done = bool(
        task.get("state") == "done" and not active_workers and not timeline_done_active
    )

    verifier_settled_before_done = False
    if evidence.get("timeline"):
        settled_index = None
        done_index = None
        for index, entry in enumerate(evidence["timeline"]):
            if settled_index is None and verifier_worker and any(
                snapshot.get("id") == verifier_worker["id"]
                and snapshot.get("state") in ("completed", "failed")
                for snapshot in entry.get("workers") or []
            ):
                if entry.get("state") != "done":
                    settled_index = index
            if done_index is None and entry.get("state") == "done":
                done_index = index
        verifier_settled_before_done = (
            settled_index is not None and done_index is not None and settled_index < done_index
        )
    task_completed = _parse_iso(task.get("completed_at"))
    repair_finished = _parse_iso(repair_worker.get("finished_at")) if repair_worker else None
    timeline_failure_before_done = bool(
        verifier_finished
        and repair_created
        and task_completed
        and verifier_finished <= repair_created
        and repair_finished
        and repair_finished <= task_completed
        and verifier_finished <= task_completed
        and verifier_settled_before_done
        and feedback_before_repair
    )

    files = evidence["files"]
    main_workspace_unchanged = bool(
        files.get("main_sha")
        and files.get("main_sha") == files.get("initial_buggy_sha")
        and files.get("tests_sha") == files.get("initial_tests_sha")
        and files.get("git_status") == ""
        and files.get("head_after") == files.get("head_initial")
    )
    group_budget_absent = bool(
        evidence["group"].get("budget") is None
        and task.get("group_budget") is None
        and task.get("group_budget_usage") is None
        and not task.get("group_exhausted_dimensions")
        and not task.get("group_exhausted_at")
    )
    usage_row = evidence["group_usage"]
    usage_tokens_match = bool(
        usage_row
        and usage_row.get("usage", {}).get("input_tokens")
        == sum(int(r.get("input_tokens") or 0) for r in evidence["requests"])
        and usage_row.get("usage", {}).get("output_tokens")
        == sum(int(r.get("output_tokens") or 0) for r in evidence["requests"])
    )
    task_usage_budget_absent_exhausted_false = bool(
        usage_row
        and usage_row.get("task_id") == task.get("id")
        and usage_row.get("budget") is None
        and usage_row.get("exhausted") is False
        and usage_row.get("usage", {}).get("requests") == len(evidence["requests"])
        and usage_tokens_match
    )
    restart = evidence.get("restart") or {}
    restart_checks = restart.get("checks") or {}
    restart_pass = bool(
        restart.get("tested") is True
        and restart.get("pass") is True
        and restart_checks
        and all(restart_checks.values())
        and restart.get("pre_task_state") == "done"
        and restart.get("post_task_state") == "done"
        and restart.get("pre_requests") == len(evidence["requests"])
        and restart.get("post_requests") == len(evidence["requests"])
        and restart.get("pre_external_requests") == restart.get("post_external_requests")
    )

    checks = {
        "task_done": task.get("state") == "done",
        "host_verified_completion": host_verified_completion,
        "bot_completed_not_human": bot_completed,
        "collaborative_mode_no_leader": setup.get("mode") == "collaborative"
        and setup.get("leader") is None,
        "non_leader_legal_initiation": coordinator_id in (setup.get("members") or [])
        and task.get("created_by") == f"bot:{coordinator_id}"
        and (
            not setup.get("initiator_session")
            or task.get("execution_session_id") == setup.get("initiator_session")
        ),
        "real_group_inspect": len(group_inspect_calls) >= 1,
        "real_member_selection": len(set(create_members)) >= 2
        and verifier_id in create_members
        and implementer_id in create_members
        and verifier_id in recipients
        and implementer_id in recipients,
        "real_verifier_failure": real_verifier_failure,
        "failure_result_persisted": result_persisted,
        "failure_feedback_delivered": failure_feedback_delivered,
        "failure_persisted_and_delivered": failure_persisted_and_delivered,
        "failure_before_repair": feedback_before_repair,
        "failed_worker_resolved": failed_worker_resolved,
        "timeline_failure_before_done": timeline_failure_before_done,
        "real_repair_worker_completed": repair_worker_completed,
        "repair_really_wrote_new_version": repair_really_wrote_new_version,
        "repair_real_command_exit_0": repair_command_exit_0,
        "runtime_verification_report_verified": report_verified,
        "repair_verification_current": version_ok,
        "verification_passed_acceptance": verification_passed_acceptance,
        "worker_scoped_acceptance": worker_scoped_acceptance,
        "no_main_workspace_acceptance": no_main_workspace_acceptance,
        "host_check_mentions_verified_worker": host_check_mentions_verified_worker,
        "completion_evidence_verified": completion_evidence_verified,
        "verifier_not_used_for_completion": verifier_not_used_for_completion,
        "main_workspace_unchanged": main_workspace_unchanged,
        "group_budget_absent": group_budget_absent,
        "task_usage_budget_absent_exhausted_false": task_usage_budget_absent_exhausted_false,
        "no_active_workers_at_done": no_active_workers_at_done,
        "restart_pass": restart_pass,
    }
    observations = {
        "verifier_worker_id": verifier_worker["id"] if verifier_worker else None,
        "verifier_lifecycle": verifier_state,
        "verifier_test_exit_code": verifier_test_exit,
        "verifier_verification_status": verifier_report.get("status"),
        "verifier_verification_record_states": [
            record.get("state") for record in verifier_report.get("records") or []
        ],
        "verifier_dismissed": bool(verifier_worker and verifier_worker.get("dismissed")),
        "verifier_terminal_event_state": (
            verifier_terminal_event.get("state") if verifier_terminal_event else None
        ),
        "failure_feedback_synchronous_wait_or_get": sync_ok,
        "failure_feedback_wake_event": wake_ok,
        "failure_feedback_channel": channel,
        "feedback_at": feedback_time.isoformat() if feedback_time else None,
        "verifier_finished_at": verifier_worker.get("finished_at") if verifier_worker else None,
        "unresolved_workers": unresolved_workers,
        "repair_worker_id": repair_id,
        "repair_worker_state": repair_worker.get("state") if repair_worker else None,
        "repair_worker_verification_status": repair_report.get("status"),
        "repair_verification_workspace_version": (
            matching_record.get("workspace_version") if matching_record else None
        ),
        "repair_verification_current_version": (
            matching_record.get("current_workspace_version") if matching_record else None
        ),
        "repair_command_call_id": matching_record.get("call_id") if matching_record else None,
        "product_requests": len(evidence["requests"]),
        "ledger_requests": (
            ((evidence["ledger"].get("final") or {}).get("scenarios") or {})
            .get("g03_g04", {})
            .get("requests_sent")
        ),
        "completion_evidence_refs": sorted(collect_worker_refs(completion_evidence)),
        "completion_acceptance_refs": sorted(collect_worker_refs(acceptance)),
        "restart_source": evidence["source_paths"].get("restart"),
    }
    failed_checks = [key for key, value in checks.items() if not value]
    return {
        "ok": not failed_checks,
        "checks": checks,
        "failed_checks": failed_checks,
        "observations": observations,
    }


def _source_digest(evidence: dict) -> dict:
    return {
        key: _sha256_file(Path(path))
        for key, path in sorted((evidence.get("source_paths") or {}).items())
    }


def corrected_efficiency_inputs(evidence: dict, corrected: dict) -> dict:
    checks = corrected.get("checks") or {}
    repair = _select_repair_worker(evidence)[0]
    repair_sha = None
    if repair:
        repair_sha = (evidence["files"].get("worker_files") or {}).get(repair["id"])
    return {
        "business_result": "trusted_done" if corrected.get("ok") else "not_trusted",
        "final_test_exit_code": 0 if checks.get("repair_real_command_exit_0") else None,
        "delivered_files": 0,
        "delivered_version_sha256": repair_sha,
        "rework_count": 1
        if checks.get("real_verifier_failure") and checks.get("repair_really_wrote_new_version")
        else 0,
        "failed_verifications": 1 if checks.get("real_verifier_failure") else 0,
        "failed_test_executions": 1 if checks.get("real_verifier_failure") else 0,
        "worker_attempts": sum(int(w.get("attempt") or 0) for w in evidence["workers"]),
        "human_interventions": 0,
        "wake_count": 1 if (corrected.get("observations") or {}).get("failure_feedback_wake_event") else 0,
    }


def _write_replay(evidence: dict, out_path: Path) -> dict:
    legacy = evaluate_legacy(evidence)
    corrected = evaluate_corrected(evidence)
    output = {
        "scenario": "P8_2_REAL_G03_G04_OFFLINE_REPLAY",
        "replay_only": True,
        "real_provider_requests": 0,
        "real_provider_tokens": 0,
        "real_provider_cost_usd": 0.0,
        "captured_at": evidence.get("captured_at"),
        "candidate_binary": evidence.get("candidate_binary"),
        "source_evidence_sha256": _source_digest(evidence),
        "legacy": {
            **legacy,
            "original_ok": evidence.get("original_ok"),
            "original_checks": evidence.get("original_checks"),
            "matches_original_result": legacy["checks"] == evidence.get("original_checks")
            and legacy["ok"] == evidence.get("original_ok"),
        },
        "corrected": corrected,
        "legacy_efficiency_inputs": evidence.get("original_efficiency_inputs"),
        "legacy_failure_evidence": evidence.get("original_failure_evidence"),
        "corrected_efficiency_inputs": corrected_efficiency_inputs(evidence, corrected),
        "original_restart": evidence.get("original_restart"),
        "restart": evidence.get("restart"),
    }
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(output, indent=2, sort_keys=True, default=str) + "\n")
    return output


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--evidence-dir", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args(argv)
    evidence = load_evidence(args.evidence_dir)
    output = _write_replay(evidence, args.out)
    print(
        json.dumps(
            {
                "legacy_ok": output["legacy"]["ok"],
                "legacy_matches_original": output["legacy"]["matches_original_result"],
                "legacy_failed_checks": output["legacy"]["failed_checks"],
                "corrected_ok": output["corrected"]["ok"],
                "corrected_failed_checks": output["corrected"]["failed_checks"],
                "real_provider_requests": 0,
                "out": str(args.out),
            },
            indent=2,
        )
    )
    return 0 if output["legacy"]["matches_original_result"] and output["corrected"]["ok"] else 2


if __name__ == "__main__":
    raise SystemExit(main())