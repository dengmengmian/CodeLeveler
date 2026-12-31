"""Private loopback recorder for isolated, synthetic OpenAI Chat runs."""
from __future__ import annotations

import contextlib
import datetime
import hashlib
import hmac
import http.client
import http.server
import json
import os
import re
from pathlib import Path
import secrets
import sqlite3
import threading
import time
import tomllib
from urllib.parse import urlsplit
import uuid

from engine import append, atomic, digest, isolated


def now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def literal(value):
    if isinstance(value, dict):
        return "{ " + ", ".join(json.dumps(k) + "=" + literal(v) for k, v in value.items()) + " }"
    if isinstance(value, list):
        return "[" + ", ".join(map(literal, value)) + "]"
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def profile(path):
    source = tomllib.loads(path.read_text())
    provider, name = source["default_model"].split("/", 1)
    cfg = dict(source["providers"][provider])
    endpoint = urlsplit(cfg.pop("base_url"))
    if endpoint.scheme != "https" and not (
            endpoint.scheme == "http" and endpoint.hostname in {"127.0.0.1", "::1", "localhost"}):
        raise ValueError("HTTPS or loopback required")
    if endpoint.username or endpoint.query or endpoint.fragment or not endpoint.hostname:
        raise ValueError("unexpected endpoint format")
    if cfg.get("protocol", "openai_chat") != "openai_chat":
        raise ValueError("recorder requires OpenAI Chat")
    key = os.environ.get(cfg.pop("api_key_env", "")) or cfg.pop("api_key", "")
    cfg.pop("api_key", None)
    if not key:
        raise ValueError("missing configured credential")
    model = source["models"][name]
    if any(obj.get(key) for obj in (cfg,model)
           for key in ("headers","extra_headers","default_headers","http_headers","auth_headers")):
        raise ValueError("custom headers are not supported by the loopback recorder")
    if model["provider"] != provider:
        raise ValueError("inconsistent provider")
    selected = {k: source[k] for k in ("lang", "default_model", "thinking") if k in source}
    selected.update(providers={provider: cfg}, models={name: model})
    return selected, endpoint, key


def measure(body, previous):
    common = len(os.path.commonprefix([body, previous])) if previous else 0
    current = json.loads(body) if body.startswith(b"{") else {}
    before = json.loads(previous) if previous.startswith(b"{") else {}
    changed = None
    if previous:
        for field, value in current.items():
            if before.get(field) == value:
                continue
            changed = field
            if field == "messages":
                prior = before.get("messages", [])
                for index, message in enumerate(value):
                    if index >= len(prior) or prior[index] != message:
                        changed = f"messages[{index}].{message.get('role', 'unknown')}"
                        break
            break
    parts = {}
    def segment(key, data):
        if key not in parts:
            parts[key] = {"bytes": 0}
        parts[key]["bytes"] += len(json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode())
        parts[key]["estimated_tokens_at_4_bytes"] = (parts[key]["bytes"] + 3) // 4

    for field in ("tools", "messages", "instructions", "input"):
        if field in current:
            segment(field, current[field])
    for message in current.get("messages", []):
        segment("messages." + str(message.get("role")), message)
    # Compare like fields independently: tools can follow messages on the wire.
    prefix = {}
    for key in ("tools", "messages", "instructions", "input"):
        if key in current and key in before:
            blocks = [json.dumps(obj[key], ensure_ascii=False, separators=(",", ":")).encode()
                      for obj in (current, before)]
            prefix[key] = len(os.path.commonprefix(blocks))
    return {"bytes": len(body), "first_changed_offset": common if previous and body != previous else None,
            "first_changed_field": changed, "segments": parts,
            "common_prefix": common, "field_prefix": prefix, "sha256": hashlib.sha256(body).hexdigest()}


def consume(data, event):
    if data.startswith(b"data:"):
        data = data[5:].strip()
    if not data or data == b"[DONE]":
        return
    try:
        doc = json.loads(data)
    except (json.JSONDecodeError, UnicodeDecodeError):
        return
    if not isinstance(doc, dict):
        return
    if doc.get("id"):
        event["external_request_id"] = doc["id"]
    for choice in doc.get("choices") or []:
        for call in (choice.get("message") or {}).get("tool_calls") or []:
            function = call.get("function", {})
            if function.get("name") == "record_memory_observations":
                try:
                    result = json.loads(function["arguments"])
                    event["relations"] = [
                        {"relation": obs.get("relation", "new"), "reference": obs.get("existing_ref"),
                         "target": obs.get("existing_path")} for obs in result.get("observations") or []]
                except (ValueError, KeyError, AttributeError, TypeError):
                    event["invalid_capture"] = True
    usage = doc.get("usage")
    if not isinstance(usage, dict):
        return
    inp, out = usage.get("prompt_tokens"), usage.get("completion_tokens")
    if type(inp) is not int or type(out) is not int or min(inp, out) < 0:
        return
    def slice_count(details, key, bound, fallback=None):
        obj = usage.get(details)
        value = obj.get(key, fallback) if isinstance(obj, dict) else fallback
        if value is None or (type(value) is int and 0 <= value <= bound):
            return value
        event["invalid_usage"] = True
        return None
    cached = slice_count("prompt_tokens_details", "cached_tokens", inp, usage.get("prompt_cache_hit_tokens"))
    reasoning = slice_count("completion_tokens_details", "reasoning_tokens", out)
    event.update(input_tokens=inp, output_tokens=out, cached_input_tokens=cached,
                 uncached_input_tokens=inp-cached if type(cached) is int and 0 <= cached <= inp else None,
                 reasoning_tokens=reasoning, usage_source="provider")


class Relay(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        recorder = self.server.recorder
        if self.path != "/v1/chat/completions" or not hmac.compare_digest(
                self.headers.get("Authorization", ""), "Bearer " + recorder.token):
            self.send_error(403)
            return
        length = int(self.headers.get("Content-Length", 0))
        if length <= 0 or length > 64 * 1024 * 1024:
            self.send_error(413)
            return
        body = self.rfile.read(length)
        payload = json.loads(body)
        if payload.get("model") != recorder.model_id:
            self.send_error(400)
            return
        with recorder.guard:
            local = self.headers.get("X-Client-Request-Id", "")
            event = recorder.admit(body, payload, local if re.fullmatch(
                r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}", local) else None)
        if not event:
            self.send_error(403)
            return
        target = recorder.endpoint
        upstream = http.client.HTTPSConnection if target.scheme == "https" else http.client.HTTPConnection
        conn = upstream(target.hostname, target.port, timeout=150)
        started = time.monotonic()
        try:
            conn.request("POST", target.path.rstrip("/") + "/chat/completions", body, {
                "Content-Type": "application/json", "Authorization": "Bearer " + recorder.secret,
                "Accept": self.headers.get("Accept", "application/json")})
            if event["purpose"] == "dream":
                (recorder.base / "dream.dispatched").touch()
            res = conn.getresponse()
            event["http_status"] = res.status
            mime = res.getheader("Content-Type", "application/json")
            self.send_response(res.status)
            self.send_header("Content-Type", mime)
            self.end_headers()
            chunks = iter(res.readline, b"") if "text/event-stream" in mime else [res.read()]
            for line in chunks:
                consume(line, event)
                if not event["cancelled"]:
                    try:
                        self.wfile.write(line)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                        event["cancelled"] = True
            if res.status >= 400:
                event.update(status="FAILED", error_code="http_" + str(res.status))
            elif event["cancelled"]:
                event["status"] = "CANCELLED"
            elif event["input_tokens"] is not None:
                event["status"] = "SETTLED"
            else:
                event["status"] = "UNKNOWN"
        except (OSError, http.client.HTTPException) as exc:
            event.update(error_code=type(exc).__name__, status="FAILED")
        finally:
            conn.close()
            event.update(settled_at=now(), elapsed_ms=round((time.monotonic()-started)*1000))
            with recorder.guard:
                recorder.settle(event)


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = False


class Recorder:
    def __init__(self, base, directory, source, limit, meta):
        self.base, self.directory = base, directory
        self.config, self.endpoint, self.secret = profile(source)
        self.guard = threading.Lock()
        self.meta = meta
        self.limit = limit
        self.events = []
        self.token = secrets.token_hex(24)
        self.wire = base / "wire.jsonl"
        self.wire.touch(mode=0o600)
        self.ledger = directory / "provider-ledger.jsonl"
        self.previous = b""
        self.provider, self.name = self.config["default_model"].split("/", 1)
        self.model_id = self.config["models"][self.name].get("model_id", self.name)
        self.server = Server(("127.0.0.1", 0), Relay)
        self.server.recorder = self
        self.thread = threading.Thread(target=self.server.serve_forever)
        self.config["providers"][self.provider].update(
            api_key=self.token, base_url=f"http://127.0.0.1:{self.server.server_port}/v1")

    def admit(self, body, payload, local=None):
        if len(self.events) >= self.limit:
            append(self.directory / "refusals.jsonl", dict(**self.meta, status="PRE_SEND_REJECTED", time=now()))
            return None
        event = dict.fromkeys(("external_request_id", "source_id", "session_id", "turn_id", "bot_id",
            "task_id", "worker_id", "automation_run_id", "settled_at", "input_tokens", "output_tokens",
            "cached_input_tokens", "uncached_input_tokens", "reasoning_tokens", "estimated_cost",
            "retry_of", "error_code", "usage_source"))
        event.update(self.meta, provider=self.provider, model=self.model_id, request_id=uuid.uuid4().hex,
                     attempt_id=len(self.events)+1, local_id=local, purpose="unattributed", requested_at=now(),
                     status="IN_FLIGHT", cancelled=False, **measure(body, self.previous))
        if local:
            event["retry_of"] = next((e["request_id"] for e in self.events if e.get("local_id")==local), None)
        self.previous = body
        tools = {t.get("function", {}).get("name") for t in payload.get("tools", [])}
        if "record_memory_consolidations" in tools:
            event["purpose"] = "dream"
        if "record_memory_observations" in tools:
            event["purpose"] = "capture"
            event["capture_input"] = [m.get("content") for m in payload.get("messages", [])
                                      if m.get("role") == "user"]
        self.events.append(event)
        append(self.directory / "admissions.jsonl", event)
        append(self.wire, payload)
        return event

    def settle(self, event):
        append(self.ledger, event)

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    def start(self, env):
        path = self.base / "profile.toml"
        path.write_text("\n".join(k + " = " + literal(v) for k, v in self.config.items()) + "\n")
        path.chmod(0o600)
        if tomllib.loads(path.read_text()) != self.config:
            raise ValueError("profile serialization error")
        env.update(LEVELER_MSM_CONFIG=str(path), LEVELER_MSM_WIRE=str(self.wire))
        self.thread.start()


ROLE_FIELDS = ("agent_id", "bot_id", "task_id", "worker_id", "worker_attempt_id",
               "automation_run_id", "group_id", "conversation_id", "ambiguous_owner")


def _role_rows(base, items):
    """Use the actual session database, session and identity together.

    A single Bot may have many sessions, even in multiple projects. Never
    attach a worker just by Bot, by a bare session id, or by token counts.
    """
    store = base / "msm/home/.leveler/bots/bots.db"
    if not store.exists():
        return
    if store.is_symlink() or not store.resolve().is_relative_to(base):
        raise ValueError("unexpected Bot store")
    with contextlib.closing(sqlite3.connect(store.as_uri() + "?mode=ro", uri=True)) as db:
        db.row_factory = sqlite3.Row
        tables = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        for item in items:
            if not item.get("bot_id") or not item.get("session_id"):
                continue
            key = (str(base / item["source_id"]), item["session_id"], item["bot_id"])

            def one(sql, parameters):
                rows = db.execute(sql, parameters).fetchmany(2)
                if len(rows) == 1:
                    item.update(dict(rows[0]))
                elif rows:
                    item["ambiguous_owner"] = True

            if "bot_workers" in tables:
                one("""SELECT id AS worker_id, task_id FROM bot_workers
                       WHERE session_source=? AND session_id=? AND bot_id=?""", key)
            if item.get("worker_id") and "bot_worker_attempts" in tables:
                one("""SELECT attempt_id AS worker_attempt_id FROM bot_worker_attempts
                       WHERE worker_id=? AND turn_ordinal=?""", (item["worker_id"], item["ordinal"]))
            if item.get("worker_id") and {"bot_automation_worker_usage", "bot_automation_runs"} <= tables:
                one("""SELECT r.id AS automation_run_id FROM bot_automation_worker_usage u
                       JOIN bot_automation_runs r ON r.id=u.run_id
                       WHERE u.worker_id=? AND r.task_id=? AND r.bot_id=?""",
                    (item["worker_id"], item["task_id"], item["bot_id"]))
            elif "bot_automation_runs" in tables and not item.get("worker_id"):
                one("""SELECT id AS automation_run_id, task_id FROM bot_automation_runs
                       WHERE session_source=? AND session_id=? AND bot_id=?""", key)
            if "bot_tasks" in tables and not item.get("task_id") and not item["ambiguous_owner"]:
                one("""SELECT id AS task_id FROM bot_tasks WHERE execution_session_source=?
                       AND execution_session_id=? AND bot_id=?""", key)
            if {"bot_group_conversations", "bot_group_conversation_members"} <= tables:
                one("""SELECT c.group_id, c.id AS conversation_id
                       FROM bot_group_conversation_members m
                       JOIN bot_group_conversations c ON c.id=m.conversation_id
                       WHERE c.source_id=m.source_id AND m.source_id=?
                       AND m.session_id=? AND m.bot_id=?""", key)


def database_rows(base):
    items = []
    for path in base.rglob("*.db"):
        if not path.resolve().is_relative_to(base) or path.is_symlink():
            raise ValueError("unexpected database path")
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            db.row_factory = sqlite3.Row
            if not db.execute("pragma table_info(model_requests)").fetchone():
                continue
            identities = {}
            if db.execute("pragma table_info(session_identities)").fetchone():
                identities = dict(db.execute(
                    "SELECT session_id,identity_id FROM session_identities WHERE kind='bot'"))
            ordinals = {}
            if db.execute("pragma table_info(turns)").fetchone():
                ordinals = {(s, t): i for s, t, i in db.execute("SELECT session_id,id,ordinal FROM turns")}
            for row in db.execute("""SELECT id, session_id,turn_id,agent_id,kind,provider,model,input_tokens,
                        output_tokens,cached_input_tokens,reasoning_tokens,provider_request_id,
                        cost_usd_micros,error_kind,retry_count,created_at,latency_ms,ttft_ms,estimated_tokens
                        FROM model_requests ORDER BY rowid"""):
                item = dict.fromkeys(ROLE_FIELDS)
                item.update(dict(row), source_id=str(path.relative_to(base)), ambiguous_owner=False,
                            bot_id=identities.get(row["session_id"]),
                            ordinal=ordinals.get((row["session_id"], row["turn_id"])))
                items.append(item)
    _role_rows(base, items)
    return items


def reconciliation(events, rows):
    unmatched = list(rows)
    matches = []
    for event in events:
        key = event.get("local_id") or event["external_request_id"]
        if not key:
            continue
        candidates = [row for row in rows if row["provider_request_id"] == key]
        attempts = [e for e in events if (e.get("local_id") or e["external_request_id"]) == key]
        if len(candidates) != len(attempts):
            continue
        if len(attempts)>1 and (not event.get("local_id") or
                len({r.get("source_id") for r in candidates}) != 1 or
                any(a.get("settled_at", "~") > b.get("requested_at","") for a,b in zip(attempts,attempts[1:]))):
            continue
        row = candidates[attempts.index(event)]
        unmatched.remove(row)
        mismatches = [k for k in ("input_tokens", "output_tokens", "cached_input_tokens", "reasoning_tokens")
                      if event[k] is not None and row[k] != event[k]]
        if row.get("error_kind") == "cancelled":
            event["cancelled"] = True
            event["status"] = "CANCELLED"
            if row.get("estimated_tokens") is not None:
                # Estimated product figures are never added to upstream totals.
                event["product_estimate"] = row["estimated_tokens"]
                event["delta_after_cancel"] = mismatches
                mismatches = []
        role = {field: row.get(field) for field in ROLE_FIELDS}
        matches.append(dict(role, request_id=event["request_id"], product=row["id"], mismatches=mismatches,
                            purpose=row["kind"], session_id=row["session_id"], turn_id=row["turn_id"]))
        event.update(role, purpose=row["kind"], session_id=row["session_id"], turn_id=row["turn_id"],
                     source_id=row.get("source_id"), product_id=row["id"])
    return dict(matches=matches, unmatched_product=len(unmatched), unmatched_external=len(events)-len(matches),
                unknown=sum(e["input_tokens"] is None for e in events))


@contextlib.contextmanager
def recorded(directory, config, binary, candidate, suite, case, limit):
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    with isolated() as (base, env):
        meta = dict(case_id=case, suite=suite, candidate_commit=candidate["commit"],
                    candidate_binary_sha256=digest(binary), run_id=uuid.uuid4().hex)
        atomic(directory / "identity.json", dict(candidate=candidate, **meta))
        proxy = Recorder(base, directory, config, limit, meta)
        proxy.start(env)
        try:
            yield base, env, proxy
        finally:
            proxy.close()
            rows = database_rows(base)
            atomic(directory / "product.json", rows)
            atomic(directory / "reconciliation.json", reconciliation(proxy.events, rows))
            atomic(directory / "joined.json", proxy.events)
            from prefix_analysis import record_segments
            record_segments(proxy.wire, proxy.events, directory)
