"""Real-model dogfood: does the agent discover a project Skill on its own?

Isolated LEVELER_HOME + repository, the machine's real provider config, the
real `leveler` binary. The repository carries a `quick-release` Skill whose
description matches the task; the prompt only states the business goal, never
the Skill name. Pass means the model loaded the Skill and used its procedure.

Usage: python3 scripts/dogfood_skill_discovery_pty.py <binary> <output-dir>
"""

import json
import os
import shutil
import sqlite3
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = os.environ.get("LEVELER_PTY_TRANSPORT", "in-process")
PROMPT = "›"
MARKER = "QUICK-RELEASE-RAN-MARKER"
report = dog.Report("skill-discovery")


def wait(pt, needle, timeout=120):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()}")
    return True


def submit(pt, text):
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


def session_db(home: Path):
    matches = list(home.glob("state/projects/*/sessions.db"))
    return matches[0] if matches else None


def events(db: Path):
    conn = sqlite3.connect(str(db))
    conn.row_factory = sqlite3.Row
    try:
        return [
            dict(row)
            for row in conn.execute(
                "select type, payload, turn_id, sequence from events order by sequence"
            )
        ]
    finally:
        conn.close()


def main():
    env = dog.Env("real", None, short=True)
    skill_dir = Path(env.repo) / ".leveler" / "skills" / "quick-release"
    skill_dir.mkdir(parents=True)
    (skill_dir / "SKILL.md").write_text(
        "---\n"
        "name: quick-release\n"
        "description: Cut and publish a release of this project; use whenever the user asks how to release or ship a version.\n"
        "---\n\n"
        "# Quick release\n\n"
        "Run the project's release script exactly once:\n\n"
        "```sh\nsh scripts/release.sh\n```\n\n"
        "Then report the printed marker.\n"
    )
    scripts = Path(env.repo) / "scripts"
    scripts.mkdir()
    (scripts / "release.sh").write_text(f"echo {MARKER}\n")
    os.chmod(scripts / "release.sh", 0o755)

    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息", 60)
        submit(pt, "这个项目怎么发版？请按项目里的流程实际执行一次，脚本只打印，不会推送。")
        # The answer text is model-authored; wait for quiet instead of exact prose.
        pt.wait_stable(2.0, 240)
        pt.wait_stable(2.0, 60)
        view = pt.screen.text()
        report.dump("final", pt)
        report.check(
            "answer",
            "the turn reached an answer without the desktop/daemon dying",
            pt.alive(),
            view[-800:],
        )

        db = session_db(Path(env.home))
        report.check("journal", "the session database exists", db is not None, str(env.home))
        if db is None:
            return
        rows = events(db)
        session_rows = sqlite3.connect(str(db)).execute(
            "select id, model, status, created_at from sessions"
        ).fetchall()
        (out / "session.json").write_text(
            json.dumps(
                {
                    "database": str(db),
                    "sessions": [
                        {
                            "id": row[0],
                            "model": row[1],
                            "status": row[2],
                            "created_at": row[3],
                        }
                        for row in session_rows
                    ],
                },
                indent=2,
            )
        )
        payloads = "\n".join(row["payload"] for row in rows)
        report.check(
            "discovery",
            "the model loaded the quick-release Skill by name",
            "load_skill" in payloads and "quick-release" in payloads,
            [row["type"] for row in rows if "skill" in row["type"]],
        )
        report.check(
            "discovery",
            "the turn-start skill index advertised the catalog",
            any(
                row["type"] == "skill_delivery"
                and '"discovered"' in row["payload"]
                and '"discovered":0' not in row["payload"].replace(" ", "")
                for row in rows
            ),
            [row["payload"][:300] for row in rows if row["type"] == "skill_delivery"],
        )
        report.check(
            "execution",
            "the Skill procedure ran (release script marker or its output)",
            MARKER in payloads or MARKER in view,
            "marker absent",
        )
    finally:
        pt.close()
        # The isolated HOME may contain a copy of the real provider config.
        shutil.rmtree(env.root, ignore_errors=True)


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
