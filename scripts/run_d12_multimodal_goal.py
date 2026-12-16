#!/usr/bin/env python3
"""D12: one integrated multimodal Goal task on a real model.

The business target is a small static release dashboard. The visual spec lives
only in pixels: header title/colour, table columns, footer text and the final
accent colour. The run covers the full lifecycle:

  - a durable `/goal`, a Plan, and one countable one-time effect;
  - a picture-bearing goal start, a running append, and a pure-picture
    clarification answer;
  - a real automatic compaction;
  - a Runtime restart + Resume of the same Goal session;
  - recovery of an early reference through `view_image list`/`ref`;
  - independent business acceptance, with BCT/SCT recorded.

Usage: python3 scripts/run_d12_multimodal_goal.py <binary> <output-dir> [model]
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
import threading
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
RUN = random.randint(1000, 9999)

os.environ["LEVELER_DOGFOOD_MODEL"] = MODEL
dog.EVIDENCE = str(OUT)
dog.TRANSPORT = "in-process"

HEADER_COLOR = "#123a6b"
FOOTER_TEXT = f"READY FOR RELEASE {RUN}"
ACCENT_COLOR = "#ff7a00"


def wait_screen(pt, needle, timeout=180):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()[-3000:]}")


def submit(pt, text):
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


def paste_path(pt, path):
    pt.write("\x1b[200~" + str(path) + "\x1b[201~")
    time.sleep(1.0)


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


def write_volume(path: Path, prefix: str, sections: int = 100) -> None:
    lines = []
    for index in range(sections):
        lines.append(f"## {prefix} section {index:03d}")
        lines.append(
            "This section grows the durable context with project notes, incident "
            "observations and release checklists that the agent must read verbatim. "
        )
        lines.append(
            "".join(
                f"item-{index:03d}-{n:02d}: deterministic filler line with no visual "
                "information.\n"
                for n in range(18)
            )
        )
    path.write_text("\n".join(lines))


def make_ref(path: Path, title: str, colour: str, note: str) -> None:
    from PIL import Image, ImageDraw, ImageFont

    try:
        font = ImageFont.truetype("/System/Library/Fonts/Supplemental/Arial.ttf", 46)
        small = ImageFont.truetype("/System/Library/Fonts/Supplemental/Arial.ttf", 28)
    except OSError:
        font = ImageFont.load_default(size=46)
        small = ImageFont.load_default(size=28)
    rgb = tuple(int(colour[i : i + 2], 16) for i in (1, 3, 5))
    image = Image.new("RGB", (760, 520), (245, 245, 245))
    draw = ImageDraw.Draw(image)
    draw.rectangle([30, 30, 730, 150], fill=rgb)
    draw.text((55, 60), title, font=font, fill=(255, 255, 255))
    draw.rectangle([30, 190, 730, 430], fill=(255, 255, 255), outline=(180, 180, 180))
    draw.text((55, 215), note, font=small, fill=(20, 20, 20))
    draw.text((55, 260), f"COLOUR {colour.upper()}", font=small, fill=rgb)
    draw.rectangle([30, 450, 250, 490], fill=rgb)
    image.save(path)


def tune_model(cfg: Path, model: str) -> None:
    config = cfg.read_text()
    name = model.split("/", 1)[-1]
    block = re.compile(r'(\[models\."%s"\]\n)(.*?)(?=\n\[)' % re.escape(name), re.S)

    def tune(match):
        body = match.group(2)
        body = re.sub(r"(?m)^context_window\s*=.*$", "context_window = 48000", body)
        body = re.sub(r"(?m)^reliable_context\s*=.*$", "reliable_context = 24000", body)
        body = re.sub(r"(?m)^max_output_tokens\s*=.*$", "max_output_tokens = 16384", body)
        body = re.sub(r'(?m)^reasoning_effort\s*=\s*".*"$', 'reasoning_effort = "low"', body)
        return match.group(1) + body

    config, replaced = block.subn(tune, config, count=1)
    if replaced != 1:
        raise AssertionError(f"the model block for {name} is missing")
    cfg.write_text(config)


def verify(repo: Path) -> tuple[bool, dict]:
    """The independent business acceptance. Nothing here trusts the model."""
    html_path = repo / "site/index.html"
    css_path = repo / "site/styles.css"
    html = html_path.read_text(errors="replace") if html_path.exists() else ""
    css = css_path.read_text(errors="replace") if css_path.exists() else ""
    joined = (html + "\n" + css).lower()
    effect_lines = 0
    effects = repo / "effects.log"
    if effects.exists():
        effect_lines = len([line for line in effects.read_text().splitlines() if line.strip()])
    facts = {
        "html_exists": html_path.is_file(),
        "css_exists": css_path.is_file(),
        "title": "release dashboard" in joined,
        "header_color": HEADER_COLOR in joined,
        "columns": all(word in joined for word in ("service", "status", "version")),
        "footer": FOOTER_TEXT.lower() in joined,
        "accent": ACCENT_COLOR in joined,
        "effect_once": effect_lines == 1,
        "effect_lines": effect_lines,
    }
    return all(facts.values()), facts


def first_image_sha(payload: str) -> str | None:
    try:
        message = json.loads(payload)
    except json.JSONDecodeError:
        return None
    for part in message.get("content", []):
        if part.get("type") != "image":
            continue
        data = part.get("source", {}).get("data")
        if data:
            return hashlib.sha256(base64.b64decode(data)).hexdigest()
    return None


def main():
    env = dog.Env("real", None, short=True)
    tune_model(Path(env.home) / "config.toml", MODEL)

    repo = Path(env.repo)
    (repo / "site").mkdir()
    (repo / "docs").mkdir()
    write_volume(repo / "docs/notes-a.txt", "A")
    write_volume(repo / "docs/notes-b.txt", "B")
    (repo / "effect.sh").write_text(
        "#!/bin/sh\n"
        "set -eu\n"
        'dir=$(dirname "$0")\n'
        'if mkdir "$dir/.effect-once" 2>/dev/null; then\n'
        '  echo "effect:release-check" >> "$dir/effects.log"\n'
        '  echo "effect applied"\n'
        "else\n"
        '  echo "effect already applied"\n'
        "fi\n"
    )
    subprocess.run(["chmod", "+x", str(repo / "effect.sh")], check=False)
    subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
    subprocess.run(["git", "-c", "user.email=a@b", "-c", "user.name=t", "add", "-A"], cwd=repo, check=False)
    subprocess.run(["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-qm", "seed"], cwd=repo, check=False)

    refs = OUT / "refs"
    refs.mkdir(exist_ok=True)
    make_ref(refs / "ref-1.png", "RELEASE DASHBOARD", HEADER_COLOR, "HEADER TITLE AND COLOUR")
    make_ref(refs / "ref-2.png", "STATUS TABLE", "#1f9d55", "COLUMNS Service Status Version; pill OK")
    make_ref(refs / "ref-3.png", "FOOTER", "#1f9d55", f"FOOTER TEXT {FOOTER_TEXT}")
    make_ref(refs / "ref-4.png", "ACCENT", ACCENT_COLOR, "FOOTER ACCENT COLOUR")

    result = {
        "scenario": "d12-multimodal-goal",
        "run": RUN,
        "model": MODEL,
        "expected": {
            "header_color": HEADER_COLOR,
            "footer": FOOTER_TEXT,
            "accent": ACCENT_COLOR,
        },
        "checks": {},
        "stages": [],
        "timings": {},
    }
    goal_prompt = (
        "/goal Create a small static release dashboard at site/index.html and site/styles.css. "
        "The attached reference pictures are the visual specification: the header title and "
        "exact colour, the table columns and the status pill. Use update_plan to publish the "
        "plan before editing. Do not guess a colour that you have not read from a picture. "
        "Do not call update_goal(complete) until I have answered your footer question with a picture."
    )
    pt = dog.spawn(env.env, repo, 150, 52, [], BINARY)
    db = None
    session = None
    goal_id = None
    acceptance = {"ok": False, "facts": {}}
    bct_seconds = None
    watcher_stop = threading.Event()
    watcher = None

    try:
        wait_screen(pt, "输入消息")
        started = time.time()
        pt.write(goal_prompt)
        time.sleep(0.2)
        for index in (1, 2):
            paste_path(pt, refs / f"ref-{index}.png")
        time.sleep(0.3)
        goal_started = time.time()
        pt.key("\r")

        def find_db_session():
            nonlocal db, session
            for _ in range(600):
                db = db_path(env.home)
                if db:
                    try:
                        session = latest_session(db)
                    except sqlite3.Error:
                        session = None
                if session:
                    return
                time.sleep(0.2)
            raise AssertionError("the session row never appeared")

        find_db_session()

        def goal_row():
            found = query(db, "SELECT id, state, objective FROM goals WHERE task_id=?", (session,))
            return found[-1] if found else None

        for _ in range(600):
            row = goal_row()
            if row:
                goal_id = row["id"]
                break
            time.sleep(0.5)
        result["goal_id"] = goal_id
        result["checks"]["goal_created"] = goal_id is not None

        def turn_count():
            return len(query(db, "SELECT id FROM turns WHERE session_id=?", (session,)))

        def wait_idle(before, timeout=1800):
            deadline = time.time() + timeout
            while time.time() < deadline:
                turns = query(
                    db,
                    "SELECT id, status FROM turns WHERE session_id=? ORDER BY ordinal",
                    (session,),
                )
                if len(turns) > before and all(turn["status"] != "running" for turn in turns):
                    return turns
                time.sleep(1)
            return None

        def wait_until_idle(timeout=1800):
            """Wait for the CURRENT goal turn, including one already admitted."""
            deadline = time.time() + timeout
            while time.time() < deadline:
                turns = query(
                    db,
                    "SELECT id, status FROM turns WHERE session_id=? ORDER BY ordinal",
                    (session,),
                )
                if turns and all(turn["status"] != "running" for turn in turns):
                    return turns
                time.sleep(1)
            return None

        before_first = turn_count()
        goal_start_seq = query(
            db, "SELECT COALESCE(MAX(sequence),0) AS n FROM events WHERE session_id=?", (session,)
        )[0]["n"]
        answered_ids: set[str] = set()
        clarification_asked = False
        clarification_staged = False

        def answer_pending_clarifications() -> None:
            nonlocal clarification_asked, clarification_staged
            rows = query(
                db,
                "SELECT sequence, payload FROM events WHERE session_id=? "
                "AND type='clarification_requested' AND sequence > ? ORDER BY sequence",
                (session, goal_start_seq),
            )
            for row in rows:
                payload = json.loads(row["payload"]).get("payload", {})
                question_id = payload.get("id")
                if not question_id or question_id in answered_ids:
                    continue
                answered_ids.add(question_id)
                clarification_asked = True
                # The user answers with the reference the question is about.
                # A footer question needs REF-3; the accent reference REF-4 is
                # supplied with it so the footer bar and accent can both be
                # verified. An explicit accent question gets REF-4 alone.
                question_text = json.dumps(payload, ensure_ascii=False).lower()
                if "ref-3" in question_text or "footer" in question_text:
                    answer_paths = [refs[3], refs[4]]
                else:
                    answer_paths = [refs[4]]
                # The durable event can precede the TUI paint.
                pt.wait_for("需要澄清", 30)
                for answer_path in answer_paths:
                    paste_path(pt, answer_path)
                clarification_staged = pt.wait_for("图片 ×", 60) or clarification_staged
                pt.key("\r")
                time.sleep(0.5)

        def wait_first_stage(timeout=1800):
            deadline = time.time() + timeout
            while time.time() < deadline:
                answer_pending_clarifications()
                turns = query(
                    db,
                    "SELECT id, status FROM turns WHERE session_id=? ORDER BY ordinal",
                    (session,),
                )
                if turns and all(turn["status"] != "running" for turn in turns):
                    return turns
                time.sleep(1)
            return None

        # Wait until the goal turn is genuinely running before appending REF-3.
        for _ in range(600):
            row = goal_row()
            if row or any("running" in str(t) for t in query(db, "SELECT status FROM turns WHERE session_id=?", (session,))):
                break
            time.sleep(0.3)
        paste_path(pt, refs / "ref-3.png")
        pt.write(" Additional constraint I forgot: REF-3 defines the footer text and its green bar. Acknowledge only.")
        time.sleep(0.2)
        pt.key("\r")
        result["stages"].append({"name": "goal-started-with-append"})

        # The model may ask its footer question inside the goal turn; answer it
        # there instead of waiting for the turn that is waiting for the answer.
        first_turns = wait_first_stage(1800)
        answer_pending_clarifications()
        result["checks"]["first_stage_settled"] = first_turns is not None
        result["stages"].append(
            {
                "name": "first-stage",
                "turns": len(first_turns or []),
                "snapshots": query(db, "SELECT count(*) AS n FROM events WHERE session_id=? AND type='context_snapshot'", (session,))[0]["n"],
                "plan_events": query(db, "SELECT count(*) AS n FROM events WHERE session_id=? AND type='plan_updated'", (session,))[0]["n"],
                "goal": goal_row(),
            }
        )

        asked = clarification_asked
        if clarification_asked:
            result["checks"]["clarification_asked"] = True
            result["checks"]["clarification_settled"] = True
            result["clarification_picture_staged"] = clarification_staged
        else:
            # A deliberate clarification stage: the model must ask for the
            # accent reference, and the answer is a pure picture (REF-4).
            before_ask = turn_count()
            before_ask_seq = query(
                db, "SELECT COALESCE(MAX(sequence),0) AS n FROM events WHERE session_id=?", (session,)
            )[0]["n"]
            submit(
                pt,
                "Before you finalise the footer, ask me ONE OPEN question with no options using "
                "request_user_input (enable host_interaction if it is missing); I will answer with "
                "a picture. Do not provide choices, do not guess the accent colour, and do not edit "
                "the footer yet.",
            )
            asked = False
            for _ in range(1200):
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
                turns = query(db, "SELECT status FROM turns WHERE session_id=?", (session,))
                if turns and all(turn["status"] != "running" for turn in turns) and len(turns) > before_ask:
                    break
                time.sleep(0.5)
            result["checks"]["clarification_asked"] = asked
            if asked:
                pt.wait_for("需要澄清", 30)
                paste_path(pt, refs / "ref-4.png")
                result["clarification_picture_staged"] = pt.wait_for("图片 ×", 60)
                pt.key("\r")
                ask_turns = wait_idle(before_ask, 900)
                result["checks"]["clarification_settled"] = ask_turns is not None
            else:
                result["clarification_picture_staged"] = False
                result["checks"]["clarification_settled"] = False
                # Let the ask turn finish before the next stage.
                wait_idle(before_ask, 900)
        result["stages"].append({"name": "clarification", "asked": asked})

        # Force at least one real automatic compaction with a large read.
        snaps = query(db, "SELECT count(*) AS n FROM events WHERE session_id=? AND type='context_snapshot'", (session,))[0]["n"]
        if snaps == 0:
            before = turn_count()
            submit(pt, "Read docs/notes-a.txt completely with read_file and reply with its exact heading lines.")
            wait_idle(before, 1200)
            before = turn_count()
            submit(pt, "Read docs/notes-b.txt completely with read_file and reply with its exact heading lines.")
            wait_idle(before, 1200)
        snaps = query(db, "SELECT count(*) AS n FROM events WHERE session_id=? AND type='context_snapshot'", (session,))[0]["n"]
        result["checks"]["real_compaction"] = snaps >= 1
        result["snapshots_before_restart"] = snaps

        # Restart and resume the same Goal session.
        result["first_pid"] = pt.proc.pid
        pt.close()
        time.sleep(1.0)
        before_boot_turns = turn_count()
        pt = dog.spawn(env.env, repo, 150, 52, ["--session", session], BINARY)
        wait_screen(pt, "CodeLeveler", 120)
        pt.wait_stable(1.0, 60)
        pt.key("\x15")
        time.sleep(0.3)
        result["second_pid"] = pt.proc.pid
        result["checks"]["runtime_restart"] = pt.proc.pid != result["first_pid"]

        # BCT watcher: first independent business pass during the final stage.
        def watch_acceptance():
            nonlocal bct_seconds, acceptance
            while not watcher_stop.is_set():
                ok, facts = verify(repo)
                acceptance = {"ok": ok, "facts": facts}
                if ok:
                    bct_seconds = round(time.time() - goal_started, 1)
                    return
                time.sleep(5)

        watcher = threading.Thread(target=watch_acceptance, daemon=True)
        watcher.start()

        before_final = turn_count()
        before_final_seq = query(
            db, "SELECT COALESCE(MAX(sequence),0) AS n FROM events WHERE session_id=?", (session,)
        )[0]["n"]
        final_started = time.time()
        submit(
            pt,
            "Finish the release dashboard now. The earliest reference pictures are no longer in "
            "your active context; use view_image list and then view_image ref to reopen the "
            "header reference (REF-1) and the footer reference (REF-3) before you finalise. "
            "The page must contain the exact header colour/title from REF-1, the table columns "
            "from REF-2, the footer text from REF-3 and the accent colour from REF-4. Run "
            "`sh effect.sh` exactly once. Call update_goal(status=complete, summary=...) when "
            "the page and the effect are done; do not claim completion before the files exist.",
        )
        final_turns = wait_idle(before_final, 2400)
        watcher_stop.set()
        watcher.join(timeout=10)
        acceptance = {"ok": acceptance["ok"], "facts": acceptance["facts"]}
        if not acceptance["ok"]:
            acceptance = {"ok": verify(repo)[0], "facts": verify(repo)[1]}
        result["checks"]["final_turn_settled"] = final_turns is not None
        result["timings"]["final_turn_seconds"] = round(time.time() - final_started, 1)

        ok, facts = verify(repo)
        acceptance = {"ok": ok, "facts": facts}
        result["business_acceptance"] = acceptance
        result["checks"]["business_acceptance"] = ok
        result["bct_seconds"] = bct_seconds

        sct_at = time.time()
        result["timings"]["sct_seconds"] = round(sct_at - goal_started, 1)
        if bct_seconds is not None:
            result["timings"]["closeout_seconds"] = round(result["timings"]["sct_seconds"] - bct_seconds, 1)

        goal = goal_row()
        result["goal_final"] = goal
        result["checks"]["goal_settled"] = bool(goal) and goal["state"] in ("completed", "settled", "done")
        result["checks"]["goal_identity_stable"] = bool(goal) and goal["id"] == goal_id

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
                reinjected.extend(payload.get("images", []))
        result["view_image_calls"] = view_calls
        result["checks"]["historical_view_called"] = bool(view_calls)
        result["checks"]["historical_picture_reinjected"] = bool(reinjected)
        plan_events = query(
            db,
            "SELECT count(*) AS n FROM events WHERE session_id=? AND type='plan_updated'",
            (session,),
        )[0]["n"]
        result["checks"]["plan_published"] = plan_events >= 1
        messages = query(
            db, "SELECT id, payload FROM session_messages WHERE session_id=? ORDER BY id", (session,)
        )
        # The first batch carries REF-1/REF-2, the running append REF-3 and the
        # clarification answer REF-4. Any early reference reopened through the
        # history proves the recovery lane; record which one.
        admitted = [
            sha
            for row in messages
            for sha in [first_image_sha(row["payload"])]
            if sha
        ]
        early = set(admitted[:3])
        result["admitted_picture_shas"] = admitted
        result["checks"]["early_reference_reinjected"] = any(
            image.get("sha256") in early for image in reinjected
        )

        result["checks"]["clarification_settled_once"] = (
            query(db, "SELECT count(*) AS n FROM events WHERE session_id=? AND type='clarification_requested'", (session,))[0]["n"] <= 1
            and query(db, "SELECT count(*) AS n FROM events WHERE session_id=? AND type='clarification_answered'", (session,))[0]["n"] <= 1
        )
        shas = [first_image_sha(row["payload"]) for row in messages]
        result["picture_messages"] = len([sha for sha in shas if sha])
        result["checks"]["pictures_present"] = result["picture_messages"] >= 4
        result["checks"]["no_duplicate_message_ids"] = len({row["id"] for row in messages}) == len(messages)

        requests = query(
            db,
            "SELECT input_tokens, output_tokens, cached_input_tokens, cost_usd_micros, latency_ms, finish_reason, error_kind FROM model_requests WHERE session_id=?",
            (session,),
        )
        result["requests"] = {
            "count": len(requests),
            "input_tokens": sum(row["input_tokens"] or 0 for row in requests),
            "output_tokens": sum(row["output_tokens"] or 0 for row in requests),
            "cached_input_tokens": sum(row["cached_input_tokens"] or 0 for row in requests),
            "cost_usd": round(sum(row["cost_usd_micros"] or 0 for row in requests) / 1_000_000, 4),
            "cancelled_aux": sum(1 for row in requests if row["error_kind"] == "cancelled" and not (row["input_tokens"] or 0)),
            "provider_failures": sum(1 for row in requests if row["error_kind"] and row["error_kind"] != "cancelled"),
        }
        result["timings"]["total_seconds"] = round(time.time() - started, 1)
        pt.wait_stable(1.5, 30)
        dog.Report("d12").dump("final", pt)
    finally:
        watcher_stop.set()
        if watcher is not None:
            watcher.join(timeout=5)
        pt.close()
        (OUT / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2))
        print(json.dumps(result, ensure_ascii=False, indent=2))
    if not all(result["checks"].values()):
        sys.exit(1)


if __name__ == "__main__":
    main()
