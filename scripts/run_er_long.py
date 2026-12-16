#!/usr/bin/env python3
"""ER-LONG: recover an early picture that fell out of the carry window.

One real model, one real TUI PTY, an isolated workspace:

  1. a text-only task anchors the session;
  2. sixteen distinct pictures arrive through ordinary submits, a running
     append, a pure-picture message and a clarification answer;
  3. enough real project text is read to force at least two automatic folds;
  4. the target picture (REF-03) is an early one, outside the 12-reference
     carry the folded context keeps;
  5. the TUI/runtime is killed and the same session is resumed in a new boot;
  6. the model is asked for the 4-digit code that exists only inside REF-03;
  7. acceptance: answer.txt matches the generated code, view_image was used,
     and the provider received the original bytes again.

Usage: python3 scripts/run_er_long.py <binary> <output-dir> [model]
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import random
import re
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import pty_dogfood as dog  # noqa: E402
import dogfood_models  # noqa: E402

BINARY = str(Path(sys.argv[1]).resolve())
OUT = Path(sys.argv[2]).resolve()
OUT.mkdir(parents=True, exist_ok=True)
MODEL = sys.argv[3] if len(sys.argv) > 3 else dogfood_models.selected_ref(require={"vision": True})
TARGET_REF = 3  # REF-03 is inside the first batch: early, not the anchor, not recent.
CODES = {i: f"{random.randint(1000, 9999)}" for i in range(1, 17)}

os.environ["LEVELER_DOGFOOD_MODEL"] = MODEL
dog.EVIDENCE = str(OUT)
dog.TRANSPORT = "in-process"


def wait_screen(pt, needle, timeout=120):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()[-3000:]}")


def submit(pt, text):
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


def paste_path(pt, path):
    pt.write("\x1b[200~" + str(path) + "\x1b[201~")
    # The token paints before the import event; a send in that gap would drop
    # the picture. Wait for the ready paint.
    time.sleep(0.9)


def db_path(home):
    matches = list(Path(home).rglob("sessions.db"))
    return max(matches, key=lambda p: p.stat().st_mtime) if matches else None


def query(db, sql, args=()):
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, args)]
    finally:
        conn.close()


def latest_session(db):
    found = query(db, "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1")
    return found[0]["id"] if found else None


def wait_new_turn_idle(db, session, before, timeout=1200):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            turns = query(
                db,
                "SELECT id, ordinal, status, owner_boot_id FROM turns "
                "WHERE session_id=? ORDER BY ordinal",
                (session,),
            )
        except sqlite3.Error:
            turns = []
        if len(turns) > before and all(turn["status"] != "running" for turn in turns):
            return turns
        time.sleep(1)
    return None


def snapshot_rows(db, session):
    return query(
        db,
        "SELECT sequence, payload FROM events WHERE session_id=? "
        "AND type='context_snapshot' ORDER BY sequence",
        (session,),
    )


def write_volume(path: Path, prefix: str, sections: int = 90) -> None:
    lines = []
    for index in range(sections):
        lines.append(f"## {prefix} section {index:03d}")
        lines.append(
            "This section grows the durable context with real project text. It records "
            "ordinary engineering notes, review observations and release checklists that "
            "the agent is asked to read verbatim. "
        )
        lines.append(
            "".join(
                f"item-{index:03d}-{n:02d}: deterministic filler line; it carries no "
                "visual information whatsoever.\n"
                for n in range(18)
            )
        )
    path.write_text("\n".join(lines))


def make_picture(path: Path, index: int, code: str) -> None:
    from PIL import Image, ImageDraw, ImageFont

    try:
        font = ImageFont.truetype("/System/Library/Fonts/Supplemental/Arial.ttf", 64)
        small = ImageFont.truetype("/System/Library/Fonts/Supplemental/Arial.ttf", 34)
    except OSError:
        font = ImageFont.load_default(size=64)
        small = ImageFont.load_default(size=34)
    hue = (index * 37) % 255
    image = Image.new("RGB", (640, 480), (18, 52, hue))
    draw = ImageDraw.Draw(image)
    draw.rectangle([40, 40, 600, 120], fill=(124, 58, 237))
    draw.rectangle([40, 160, 600, 330], fill=(240, 240, 240))
    draw.rectangle([40, 360, 600, 440], fill=(46, 204, 113))
    draw.text((70, 60), f"REF-{index:02d}", font=small, fill=(255, 255, 255))
    draw.text((70, 250), f"CODE {code}", font=font, fill=(20, 20, 20))
    image.save(path)


def tune_model(cfg: Path, model: str, effort: str) -> None:
    config = cfg.read_text()
    name = model.split("/", 1)[-1]
    block = re.compile(r'(\[models\."%s"\]\n)(.*?)(?=\n\[)' % re.escape(name), re.S)

    def tune(match):
        body = match.group(2)
        body = re.sub(r"(?m)^context_window\s*=.*$", "context_window = 40000", body)
        body = re.sub(r"(?m)^reliable_context\s*=.*$", "reliable_context = 20000", body)
        body = re.sub(r"(?m)^max_output_tokens\s*=.*$", "max_output_tokens = 16384", body)
        body = re.sub(r'(?m)^reasoning_effort\s*=\s*".*"$', 'reasoning_effort = "%s"' % effort, body)
        return match.group(1) + body

    config, replaced = block.subn(tune, config, count=1)
    if replaced != 1:
        raise AssertionError(f"the model block for {name} is missing")
    cfg.write_text(config)


def first_image_sha(db, session):
    for row in query(
        db,
        "SELECT ordinal, payload FROM session_messages WHERE session_id=? ORDER BY ordinal",
        (session,),
    ):
        try:
            message = json.loads(row["payload"])
        except json.JSONDecodeError:
            continue
        for part in message.get("content", []):
            source = part.get("source") if part.get("type") == "image" else None
            if source and source.get("kind") == "base64":
                return row["ordinal"], hashlib.sha256(
                    base64.b64decode(source["data"])
                ).hexdigest()
    return None, None


def main():
    env = dog.Env("real", None, short=True)
    effort = os.environ.get("DOGFOOD_EFFORT", "low")
    tune_model(Path(env.home) / "config.toml", MODEL, effort)

    repo = Path(env.repo)
    (repo / "docs").mkdir()
    write_volume(repo / "docs/volume-a.txt", "A")
    write_volume(repo / "docs/volume-b.txt", "B")
    write_volume(repo / "docs/volume-c.txt", "C")
    (repo / "index.html").write_text("<!doctype html><title>seed</title>\n")
    subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
    subprocess.run(
        ["git", "-c", "user.email=a@b", "-c", "user.name=t", "add", "-A"],
        cwd=repo, check=False,
    )
    subprocess.run(
        ["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-qm", "seed"],
        cwd=repo, check=False,
    )

    refs_dir = OUT / "refs"
    refs_dir.mkdir(exist_ok=True)
    refs = {}
    for index in range(1, 17):
        path = refs_dir / f"ref-{index:02d}.png"
        make_picture(path, index, CODES[index])
        refs[index] = path
    target_source_sha = hashlib.sha256(refs[TARGET_REF].read_bytes()).hexdigest()

    result = {
        "scenario": "er-long",
        "model": MODEL,
        "target_ref": TARGET_REF,
        "target_code": CODES[TARGET_REF],
        "target_source_sha256": target_source_sha,
        "checks": {},
        "stages": [],
        "snapshots": [],
    }
    pt = dog.spawn(env.env, repo, 150, 52, [], BINARY)
    db = None
    session = None
    target_sha = None
    target_ordinal = None
    try:
        wait_screen(pt, "输入消息")
        started = time.time()

        def settle(before, needle, timeout=600):
            turns = wait_new_turn_idle(db, session, before, timeout)
            if turns is None:
                raise AssertionError(f"turn {needle} never settled")
            return turns

        def turn_before():
            return len(query(db, "SELECT id FROM turns WHERE session_id=?", (session,)))

        # 1. Text-only anchor.
        submit(pt, "Start by reading docs/volume-a.txt completely with read_file and reply with its exact heading lines. Do not edit any file yet.")
        for _ in range(600):
            db = db_path(env.home)
            if db:
                try:
                    session = latest_session(db)
                except sqlite3.Error:
                    session = None
            if session:
                break
            time.sleep(0.2)
        if not session:
            raise AssertionError("the session row never appeared")
        turns = settle(0, "anchor")
        result["stages"].append({"name": "anchor", "turns": len(turns), "snapshots": len(snapshot_rows(db, session))})

        def send_one(index, text, wait=True):
            before = turn_before()
            paste_path(pt, refs[index])
            if text:
                pt.write(" " + text)
                time.sleep(0.2)
            pt.key("\r")
            if wait:
                return settle(before, text[:24] or "pure-picture")

        # 2. One ordinary message per picture. The carry window is bounded in
        # entries (messages), so the target must be many MESSAGES behind the
        # tail, not merely many pictures behind it. REF-03 is the third image
        # message; thirteen later image messages push it out of the window.
        turns = send_one(1, "Reference set REF-01. Acknowledge receipt only; do not describe the picture.")
        turns = send_one(2, "Reference set REF-02. Acknowledge receipt only; do not describe the picture.")
        turns = send_one(3, "Reference set REF-03. Acknowledge receipt only; do not describe the picture.")
        turns = send_one(4, "Reference set REF-04. Acknowledge receipt only; do not describe the picture.")
        result["stages"].append({"name": "batch-1", "turns": len(turns), "snapshots": len(snapshot_rows(db, session))})

        # 3. A running append with REF-05 while a volume read is in flight.
        before = turn_before()
        submit(
            pt,
            "Read docs/volume-b.txt and docs/volume-c.txt completely with read_file, then "
            "reply with both files' exact heading lines.",
        )
        running = False
        for _ in range(300):
            status = query(db, "SELECT status FROM sessions WHERE id=?", (session,))
            if status and status[0]["status"] == "running":
                running = True
                break
            time.sleep(0.2)
        paste_path(pt, refs[5])
        pt.write(" Additional reference REF-05 while you work. Acknowledge only.")
        time.sleep(0.2)
        pt.key("\r")
        turns = settle(before, "running-append")
        result["checks"]["running_append_seen"] = running
        result["stages"].append({"name": "batch-2", "turns": len(turns), "snapshots": len(snapshot_rows(db, session))})

        # 4. Pure-picture message with REF-06.
        turns = send_one(6, "")
        result["stages"].append({"name": "pure-pictures", "turns": len(turns), "snapshots": len(snapshot_rows(db, session))})

        # 5. Clarification answer carrying REF-09..10.
        before = turn_before()
        before_ask_seq = query(
            db, "SELECT COALESCE(MAX(sequence),0) AS n FROM events WHERE session_id=?", (session,)
        )[0]["n"]
        submit(
            pt,
            "Before you continue, ask me one OPEN question with no options using the user-question "
            "tool; I will answer with a picture. Do not provide choices and do not guess.",
        )
        asked = False
        for _ in range(600):
            # The runtime's own event is the authority; the TUI may paint the
            # question in a modal whose exact wording differs from the prompt.
            found = query(
                db,
                "SELECT 1 FROM events WHERE session_id=? AND type='clarification_requested' "
                "AND sequence > ? LIMIT 1",
                (session, before_ask_seq),
            )
            if found:
                asked = True
                break
            if "需要澄清" in pt.screen.text() or "request_user_input" in pt.screen.text():
                asked = True
                break
            # Only a SETTLED new turn proves the model did not ask. Breaking on
            # the turn merely starting discarded the question that arrives a
            # few seconds later and left the turn waiting forever.
            statuses = query(
                db, "SELECT status FROM turns WHERE session_id=?", (session,)
            )
            if len(statuses) > before and all(row["status"] != "running" for row in statuses):
                break
            time.sleep(0.5)
        result["clarification_asked"] = asked
        if asked:
            # One picture is enough to prove the answer lane. Two pastes in the
            # question panel were not confirmed by the runtime before Enter and
            # left the turn waiting, so the second reference joins a later batch.
            paste_path(pt, refs[7])
            result["clarification_picture_staged"] = pt.wait_for("图片 ×1", 60)
            pt.key("\r")
            turns = settle(before, "clarification", 600)
        else:
            result["clarification_picture_staged"] = False
            # The model answered the ask prompt instead of asking. Let that
            # turn settle before the fallback message, or the fallback becomes
            # a steer of the still-running turn and never opens one.
            if wait_new_turn_idle(db, session, before, 900) is None:
                raise AssertionError("the clarification prompt turn never settled")
            turns = send_one(7, "Reference set REF-07. Acknowledge only.")
        answered = query(
            db,
            "SELECT payload FROM events WHERE session_id=? AND type='clarification_answered' "
            "ORDER BY sequence DESC LIMIT 1",
            (session,),
        )
        answer_images = json.loads(answered[0]["payload"]).get("images", []) if answered else []
        result["clarification_answer_images"] = answer_images
        if asked:
            result["checks"]["clarification_picture_answered"] = bool(answer_images)
        else:
            result["clarification_picture_answered"] = "not_applicable"
        result["stages"].append({"name": "clarification-or-batch", "turns": len(turns), "snapshots": len(snapshot_rows(db, session))})

        # 6. REF-11..16 and fold pressure.
        for index in range(8, 17):
            turns = send_one(index, f"Reference set REF-{index:02d}. Acknowledge only.")
            if index in (9, 13):
                before = turn_before()
                submit(pt, "Read docs/volume-c.txt completely with read_file and reply with its exact heading lines.")
                settle(before, "fold-pressure")
        for prompt in (
            "Read docs/volume-c.txt completely with read_file and reply with its exact heading lines.",
            "Read docs/volume-b.txt completely again and reply with its exact heading lines.",
            "Read docs/volume-a.txt completely again and reply with its exact heading lines.",
        ):
            before = turn_before()
            submit(pt, prompt)
            settle(before, "fold-pressure")

        snapshots = snapshot_rows(db, session)
        result["snapshots"] = [
            {
                "sequence": row["sequence"],
                "has_image": '"image"' in row["payload"],
                "has_carry": "Images from earlier folded messages" in row["payload"],
            }
            for row in snapshots
        ]
        result["checks"]["two_real_folds"] = len(snapshots) >= 2
        latest = snapshots[-1]["payload"] if snapshots else ""
        latest_messages = json.loads(latest).get("payload", {}).get("messages", []) if latest else []
        latest_text = json.dumps(latest_messages, ensure_ascii=False)
        latest_has_image = any(
            isinstance(part, dict) and part.get("type") == "image"
            for message in latest_messages
            for part in (message.get("content") or [])
        )
        carry_text = json.dumps(
            [
                message
                for message in latest_messages
                if "Images from earlier folded messages" in json.dumps(message, ensure_ascii=False)
            ],
            ensure_ascii=False,
        )

        # Find the target's stored hash and ordinal by admitted picture order:
        # the first batch carried REF-01..04 in that order, so the third
        # admitted picture is REF-03.
        seen = 0
        for row in query(
            db,
            "SELECT ordinal, payload FROM session_messages WHERE session_id=? ORDER BY ordinal",
            (session,),
        ):
            try:
                message = json.loads(row["payload"])
            except json.JSONDecodeError:
                continue
            for part in message.get("content", []):
                if part.get("type") == "image":
                    seen += 1
                    if seen == TARGET_REF:
                        data = base64.b64decode(part["source"]["data"])
                        target_sha, target_ordinal = hashlib.sha256(data).hexdigest(), row["ordinal"]
        max_ordinal = query(
            db,
            "SELECT COALESCE(MAX(ordinal), 0) AS n FROM session_messages WHERE session_id=?",
            (session,),
        )[0]["n"]
        result["target_stored_sha256"] = target_sha
        result["target_message_ordinal"] = target_ordinal
        result["checks"]["target_is_middle"] = target_ordinal is not None and (target_ordinal or 0) > 2 and max_ordinal - (target_ordinal or 0) > 10
        # The model's own compaction summary may quote the ref as text. That is
        # not visual evidence and not the carry; the acceptance is "no image
        # part in the active snapshot and no ref in the carry line".
        result["checks"]["target_out_of_active_context"] = (
            bool(target_sha) and not latest_has_image and target_sha not in carry_text
        )
        result["checks"]["carry_has_other_refs"] = "Images from earlier folded messages" in latest_text

        # 7. Real runtime restart and resume of the same session.
        result["first_pid"] = pt.proc.pid
        pt.close()
        time.sleep(1.0)
        pt = dog.spawn(env.env, repo, 150, 52, ["--session", session], BINARY)
        wait_screen(pt, "CodeLeveler", 120)
        pt.wait_stable(1.0, 60)
        pt.key("\x15")
        time.sleep(0.3)
        result["second_pid"] = pt.proc.pid
        result["checks"]["runtime_restart"] = pt.proc.pid != result["first_pid"]

        # 8. Final turn: recover REF-03 by list/ref and write the code.
        before_final = turn_before()
        before_final_seq = query(
            db,
            "SELECT COALESCE(MAX(sequence), 0) AS n FROM events WHERE session_id=?",
            (session,),
        )[0]["n"]
        final_started = time.time()
        submit(
            pt,
            "Earlier in this session I sent sixteen pictures named REF-01 through REF-16. "
            "The message that carried REF-03 is no longer in your active context. Use view_image "
            "list to find the message mentioning REF-03, then view_image ref to reopen that exact "
            "picture. It contains a 4-digit code. Write only CODE=<digits> to answer.txt. "
            "Enable the media capability first if view_image is missing. Do not guess.",
        )
        final_turns = settle(before_final, "final", 1800)
        result["checks"]["final_turn_settled"] = final_turns is not None
        result["timings"] = {"final_turn_seconds": round(time.time() - final_started, 1)}

        answer_path = repo / "answer.txt"
        answer = answer_path.read_text().strip() if answer_path.exists() else ""
        result["answer"] = answer
        result["checks"]["business_acceptance"] = f"CODE={CODES[TARGET_REF]}" in answer

        final_events = query(
            db,
            "SELECT sequence, type, payload FROM events WHERE session_id=? AND sequence > ? ORDER BY sequence",
            (session, before_final_seq),
        )
        view_calls = []
        reinjected = []
        for event in final_events:
            payload = json.loads(event["payload"]).get("payload", {})
            if event["type"] == "tool_call_started" and payload.get("name") == "view_image":
                view_calls.append(payload.get("arguments", ""))
            if event["type"] == "tool_call_images":
                for image in payload.get("images", []):
                    if image.get("sha256") == target_sha:
                        reinjected.append(image)
        result["view_image_calls"] = view_calls
        result["reinjected_images"] = reinjected
        result["checks"]["view_image_list_then_ref"] = any('"list"' in args or "list" in args for args in view_calls) and any(
            (target_sha or "") in args for args in view_calls
        )
        result["checks"]["picture_reinjected"] = bool(reinjected)

        result["inputs"] = [
            {
                "id": row["id"],
                "content": row["content"][:120],
                "state": row["state"],
                "attachments": len(json.loads(row["attachments"] or "[]")),
            }
            for row in query(
                db,
                "SELECT id, content, attachments, state FROM session_inputs "
                "WHERE session_id=? ORDER BY created_at",
                (session,),
            )
        ]
        requests = query(
            db,
            "SELECT input_tokens, output_tokens, cached_input_tokens, cost_usd_micros, latency_ms, "
            "finish_reason, error_kind FROM model_requests WHERE session_id=?",
            (session,),
        )
        result["requests"] = {
            "count": len(requests),
            "input_tokens": sum(row["input_tokens"] or 0 for row in requests),
            "output_tokens": sum(row["output_tokens"] or 0 for row in requests),
            "cached_input_tokens": sum(row["cached_input_tokens"] or 0 for row in requests),
            "cost_usd": round(sum(row["cost_usd_micros"] or 0 for row in requests) / 1_000_000, 4),
            "cancelled_aux": sum(
                1 for row in requests
                if row["error_kind"] == "cancelled" and not (row["input_tokens"] or 0)
            ),
            "provider_failures": sum(
                1 for row in requests if row["error_kind"] and row["error_kind"] != "cancelled"
            ),
        }
        result["timings"]["total_seconds"] = round(time.time() - started, 1)
        pt.wait_stable(1.5, 30)
        dog.Report("er-long").dump("final", pt)
    finally:
        pt.close()
        (OUT / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2))
        print(json.dumps(result, ensure_ascii=False, indent=2))
    if not all(result["checks"].values()):
        sys.exit(1)


if __name__ == "__main__":
    main()
