#!/usr/bin/env python3
"""Real-PTY acceptance for the TUI unified memory tab (`/memory`).

Boots the real `leveler` TUI in an isolated HOME/LEVELER_HOME/Vault/workspace
through a real pseudo-terminal and verifies the unified memory tab: path-derived
scope/category/status rows, scope/status filters, fact-level correction,
archive/restore against Vault Markdown, Dream pause/resume, index rebuild,
preview detail, source line, filter typing, explicit /remember, CLI/external refresh,
promote, fact forget, error recovery, draft preservation and terminal resize at
80x24, 100x30, 120x36, 120x40 and 160x48.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))
import pty_dogfood as dog  # noqa: E402

BIN = os.environ.get("LEVELER_BIN", str(ROOT / "target/debug/leveler"))
EVIDENCE = os.environ.get(
    "LEVELER_TUI_MEMORY_EVIDENCE",
    str(ROOT / "docs/dev/msm-gsa-final-execution-v3/v3.2/evidence/tui-memory-pty.json"),
)
SIZES = [(80, 24), (100, 30), (120, 36), (120, 40), (160, 48)]
GLOBAL_TEXT = "TUI_GLOBAL 用户偏好：回答先给结论。"
NEW_FACT = "TUI_GLOBAL 用户偏好：先给结论再解释。"


def run_cli(env: dict[str, str], args: list[str], cwd: Path) -> str:
    out = subprocess.run(
        [BIN, *args], env=env, cwd=str(cwd), capture_output=True, text=True, timeout=60
    )
    if out.returncode != 0:
        raise RuntimeError(f"leveler {' '.join(args)} failed: {out.stderr}\n{out.stdout}")
    return out.stdout


def make_fixture():
    sandbox_base = "/Users/Shared" if sys.platform == "darwin" and os.path.isdir("/Users/Shared") else os.path.expanduser("~")
    temp = Path(tempfile.mkdtemp(prefix="leveler-v32-tui-memory-", dir=sandbox_base))
    user_home = temp / "user-home"
    home = temp / "leveler-home"
    workspace = temp / "workspace"
    for path in (user_home, home, workspace):
        path.mkdir(parents=True, exist_ok=True)
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
        "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
        "LANG": os.environ.get("LANG", "en_US.UTF-8"),
        "HOME": str(user_home),
        "USERPROFILE": str(user_home),
        "XDG_CONFIG_HOME": str(user_home / ".config"),
        "XDG_DATA_HOME": str(user_home / ".local" / "share"),
        "XDG_CACHE_HOME": str(user_home / ".cache"),
        "XDG_STATE_HOME": str(user_home / ".local" / "state"),
        "LEVELER_HOME": str(home),
        "LEVELER_BINARY": BIN,
        "LEVELER_LOG": "warn",
        "TERM": "xterm-256color",
        "COLORTERM": "truecolor",
    }
    vault = home / "mindspace" / "vault"
    state = home / "mindspace" / "state"
    init = json.loads(
        run_cli(
            env,
            ["mindspace", "init", "--vault", str(vault), "--state", str(state), "--name", "TUI 记忆空间", "--json"],
            workspace,
        )
    )
    space_id = init["space_id"]
    config = f"""default_model = "fixture/m"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:9"
api_key = "test-only"

[models.m]
provider = "fixture"
model_id = "m"
context_window = 131072

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"
capture_enabled = false
automatic_dream_enabled = false
manual_dream_enabled = true
batch_dream_enabled = true

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
"""
    config_path = home / "config.toml"
    config_path.write_text(config)
    os.chmod(config_path, 0o600)
    saved = run_cli(env, ["memory", "remember", GLOBAL_TEXT], workspace).strip()
    global_rel = saved.replace("Saved to memory: ", "")
    run_cli(
        env,
        ["memory", "remember", "--scope", "project", "--category", "decisions", "TUI_PROJECT 项目决策：使用 Rust。"],
        workspace,
    )
    project_key = next(p.name for p in (vault / "06-Memory" / "Projects").iterdir() if p.is_dir())
    template = (vault / global_rel).read_text()
    alphabet = "0123456789abcdefghjkmnpqrstvwxyz"

    def token(prefix: str, length: int) -> str:
        return prefix + "".join(alphabet[byte % len(alphabet)] for byte in os.urandom(length))

    def synth(rel_dir: str, name: str, text_token: str, title: str, status: str, trust: str) -> str:
        directory = vault / "06-Memory" / rel_dir
        directory.mkdir(parents=True, exist_ok=True)
        text = re.sub(r"mkp_node: nd_[0-9a-z]+", f"mkp_node: {token('nd_01', 24)}", template)
        text = re.sub(r"mkp_title: .*", f"mkp_title: {title}", text)
        text = re.sub(r"mkp_status: .*", f"mkp_status: {status}", text)
        text = re.sub(r"mkp_trust: .*", f"mkp_trust: {trust}", text)
        text = re.sub(r"src_[0-9a-z]{26}", token("src_", 26), text, count=1)
        text = text.replace(GLOBAL_TEXT, text_token)
        (directory / name).write_text(text)
        return f"06-Memory/{rel_dir}/{name}"

    bot_rel = synth(
        "Bots/bot-probe/Preferences",
        "bot-pref.md",
        "TUI_BOT 偏好：简洁。",
        "Bot 私有偏好",
        "active",
        "evidence_backed",
    )
    synth(
        f"Bots/bot-probe/Projects/{project_key}/Preferences",
        "bot-project-pref.md",
        "TUI_BOTPROJ 项目偏好。",
        "Bot 项目偏好",
        "draft",
        "claimed",
    )
    rec = json.loads(
        run_cli(
            env,
            ["mindspace", "reconcile", "--vault", str(vault), "--state", str(state), "--json"],
            workspace,
        )
    )
    if rec.get("parse_errors") or rec.get("identity_conflicts"):
        raise RuntimeError(f"fixture reconcile failed: {rec}")
    return temp, env, workspace, vault, global_rel, project_key, bot_rel


def boot(env: dict[str, str], workspace: Path, cols: int, rows: int, *, binary: str | None = None) -> dog.Pty:
    # The externally recorded journey uses the candidate's normal permission
    # policy. Keep the existing isolated keyboard fixture's settings intact.
    argv = [binary or BIN, "--repo", str(workspace), "tui", "--in-process"]
    if binary is None:
        argv += ["--auto-approve", "--permission", "full-access"]
    pty = dog.Pty(argv, env, cols, rows)
    if not (pty.wait_for("leveler", timeout=60 if binary is None else 8) or pty.wait_stable(1.0, 60)):
        pty.close()
        raise RuntimeError("the TUI never painted a frame")
    return pty


def open_memory(pty: dog.Pty) -> None:
    pty.write("/memory")
    time.sleep(0.2)
    pty.key("\r")
    if not pty.wait_for("scope=all", timeout=30):
        raise RuntimeError(f"memory tab did not load:\n{pty.screen.text()}")
    pty.wait_stable(0.8, 15)


def wait_file(path: Path, needle: str, timeout: float = 10.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            if needle in path.read_text():
                return True
        except OSError:
            pass
        time.sleep(0.15)
    return False


def main() -> int:
    report = {"scope": "real PTY leveler TUI on isolated HOME/Vault/workspace; fixture provider", "checks": [], "sizes": [], "passed": False}
    temporary = None
    try:
        temporary, env, workspace, vault, global_rel, project_key, bot_rel = make_fixture()
        report["fixture"] = {"global": global_rel, "project_key": project_key, "bot": bot_rel}

        def check(name: str, ok: bool, detail: str = "") -> None:
            report["checks"].append({"name": name, "ok": bool(ok), "detail": detail[:600]})
            if not ok:
                raise AssertionError(name + (" — " + detail if detail else ""))

        for cols, rows in SIZES:
            pty = boot(env, workspace, cols, rows)
            try:
                open_memory(pty)
                seen = pty.screen.text()
                for _ in range(3):
                    pty.key("\x1b[B")
                    time.sleep(0.25)
                    pty.wait_stable(0.4, 5)
                    seen += "\n" + pty.screen.text()
                for _ in range(3):
                    pty.key("\x1b[A")
                    time.sleep(0.15)
                pty.wait_stable(0.5, 5)
                text = pty.screen.text()
                header = "[5] 记忆" if "记忆" in seen and "[5] 记忆" in seen else "[5] Memory"
                check(
                    f"memory rows render at {cols}x{rows} with path-derived scope labels",
                    ("Global · Preferences" in seen or "全局 · Preferences" in seen)
                    and "TUI_GLOBAL" in seen and "TUI_PROJECT" in seen,
                    seen,
                )
                check(
                    f"memory rows cover project/bot/bot×project scopes at {cols}x{rows}",
                    ("Project " in seen or "项目 " in seen)
                    and "Bot 私有偏好" in seen and "Bot 项目偏好" in seen,
                    seen,
                )
                if cols >= 120:
                    check(
                        f"full scope labels and header render at {cols}x{rows}",
                        header in seen and "Bot bot-probe · Preferences" in seen
                        and ("Bot bot-probe × Project " in seen or "Bot bot-probe × 项目 " in seen),
                        seen,
                    )
                flat = "".join(seen.split())
                check(
                    f"memory tab keeps Chinese wide characters intact at {cols}x{rows}",
                    "Bot私有偏好" in flat and "Bot项目偏好" in flat and len(pty.screen.lines()) == rows,
                    seen,
                )
                report["sizes"].append({"cols": cols, "rows": rows, "first_lines": pty.screen.lines()[:6]})
            finally:
                pty.close()

        # Interactive flow at 120x36 with a resize pass.
        pty = boot(env, workspace, 120, 36)
        try:
            open_memory(pty)
            pty.key("s")
            if not pty.wait_for("scope=global", timeout=10):
                raise RuntimeError(f"scope filter did not cycle:\n{pty.screen.text()}")
            pty.wait_stable(0.6, 10)
            text = pty.screen.text()
            check("scope filter narrows the list to global memory", "scope=global" in text and "TUI_GLOBAL" in text and "TUI_PROJECT" not in text, text)

            pty.key("t")
            if not pty.wait_for("status=active", timeout=10):
                raise RuntimeError(f"status filter did not cycle:\n{pty.screen.text()}")
            pty.wait_stable(0.6, 10)
            text = pty.screen.text()
            check("status filter narrows the list to active memory", "status=active" in text and "TUI_GLOBAL" in text, text)
            pty.key("t")  # draft
            pty.key("t")  # archived
            pty.key("t")  # superseded
            pty.key("t")  # expired
            pty.key("t")  # rejected
            pty.key("t")  # deleted
            pty.key("t")  # back to all
            pty.wait_for("status=all", timeout=10)

            # Fact-level correction through the inline prompts.
            pty.key("c")
            if not pty.wait_for("Old fact line to replace", timeout=10):
                raise RuntimeError(f"correction prompt did not open:\n{pty.screen.text()}")
            pty.write(GLOBAL_TEXT)
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("New fact line", timeout=10):
                raise RuntimeError(f"second correction prompt missing:\n{pty.screen.text()}")
            pty.write(NEW_FACT)
            time.sleep(0.2)
            pty.key("\r")
            if not (pty.wait_for("Corrected fact in", timeout=25) or pty.wait_for("correct_fact", timeout=1)):
                raise RuntimeError(f"correction result missing:\n{pty.screen.text()}")
            pty.wait_stable(0.8, 10)
            note = (vault / global_rel).read_text()
            superseded_notes = [
                f.read_text() for f in (vault / "06-Memory").rglob("*.md")
                if f.resolve() != (vault / global_rel).resolve()
                and "mkp_status: superseded" in f.read_text()
                and GLOBAL_TEXT in f.read_text()
            ]
            check("fact-level correction replaces one line in active Markdown and preserves superseded history",
                  "mkp_status: active" in note and NEW_FACT in note and GLOBAL_TEXT not in note and len(superseded_notes) == 1,
                  json.dumps({"active_tail": note[-300:], "superseded_count": len(superseded_notes)}, ensure_ascii=False))

            # Narrow to active status so subsequent actions target the active note
            # rather than the newly created Superseded history note.
            pty.key("t")
            if not pty.wait_for("status=active", timeout=10):
                raise RuntimeError(f"status=active filter did not apply:\n{pty.screen.text()}")
            pty.wait_stable(0.6, 8)

            # Escape cancels an open prompt without sending.
            pty.key("f")
            if not pty.wait_for("Fact line to forget", timeout=10):
                raise RuntimeError(f"forget prompt did not open:\n{pty.screen.text()}")
            pty.key("\x1b")
            pty.wait_stable(0.5, 5)
            check("Esc cancels the fact-forget prompt", "Fact line to forget" not in pty.screen.text(), pty.screen.text())

            # Switch status filter back to all so archived note stays visible for restore,
            # while selecting the updated active note by search token.
            for _ in range(10):
                if "status=all" in pty.screen.text():
                    break
                pty.key("t")
                time.sleep(0.15)
            if not pty.wait_for("status=all", timeout=10):
                raise RuntimeError(f"could not return to status=all:\n{pty.screen.text()}")
            pty.key("/")
            time.sleep(0.2)
            pty.write("先给结论再解释")
            time.sleep(0.3)
            pty.key("\r")
            pty.wait_stable(0.6, 8)

            # Archive and restore the selected global note against real frontmatter.
            pty.key("a")
            if not pty.wait_for("Archived", timeout=25):
                raise RuntimeError(f"archive result missing:\n{pty.screen.text()}")
            check("archive writes mkp_status archived", wait_file(vault / global_rel, "mkp_status: archived"), (vault / global_rel).read_text()[:200])
            if not pty.wait_for("Preferences · archived", timeout=15):
                raise RuntimeError(f"archived state did not refresh:\n{pty.screen.text()}")
            pty.key("a")
            if not pty.wait_for("Restored", timeout=25):
                raise RuntimeError(f"restore result missing:\n{pty.screen.text()}")
            check("restore returns the note to active", wait_file(vault / global_rel, "mkp_status: active"), (vault / global_rel).read_text()[:200])

            # Dream pause/resume through the structured Dream control.
            pty.key("u")
            if not pty.wait_for("Memory Dream paused", timeout=25):
                raise RuntimeError(f"dream pause result missing:\n{pty.screen.text()}")
            status = json.loads(run_cli(env, ["memory", "dream", "--status", "--json"], workspace))
            check("Dream pause persists in the Space state", status.get("paused") is True, json.dumps(status))
            pty.key("u")
            if not pty.wait_for("Memory Dream resumed", timeout=25):
                raise RuntimeError(f"dream resume result missing:\n{pty.screen.text()}")
            status = json.loads(run_cli(env, ["memory", "dream", "--status", "--json"], workspace))
            check("Dream resume clears the paused flag", status.get("paused") is False, json.dumps(status))

            # CLI Dream control from another process converges on the open tab
            # through the bounded Dream-status fallback (state-only change): the
            # pause/resume key action must match the refreshed paused flag.
            run_cli(env, ["memory", "dream", "--pause"], workspace)
            time.sleep(7.0)
            pty.key("u")
            if not pty.wait_for("Memory Dream resumed", timeout=25):
                raise RuntimeError(f"CLI Dream pause did not reach the TUI:\n{pty.screen.text()}")
            status = json.loads(run_cli(env, ["memory", "dream", "--status", "--json"], workspace))
            check("CLI Dream pause converges on the open TUI tab", status.get("paused") is False, json.dumps(status))
            run_cli(env, ["memory", "dream", "--pause"], workspace)
            time.sleep(7.0)
            run_cli(env, ["memory", "dream", "--resume"], workspace)
            time.sleep(7.0)
            pty.key("u")
            if not pty.wait_for("Memory Dream paused", timeout=25):
                raise RuntimeError(f"CLI Dream resume did not reach the TUI:\n{pty.screen.text()}")
            status = json.loads(run_cli(env, ["memory", "dream", "--status", "--json"], workspace))
            check("CLI Dream resume converges on the open TUI tab", status.get("paused") is True, json.dumps(status))
            run_cli(env, ["memory", "dream", "--resume"], workspace)
            time.sleep(0.3)

            # Index rebuild through the Host.
            pty.key("i")
            if not pty.wait_for("Rebuilt MindSpace index", timeout=30):
                raise RuntimeError(f"reindex result missing:\n{pty.screen.text()}")
            check("reindex rebuilds the derived index", True)

            # Preview detail shows the corrected fact, Esc closes it.
            pty.key("\r")
            pty.wait_for("mkp_status: active", timeout=15)
            for _ in range(12):
                if NEW_FACT in pty.screen.text():
                    break
                pty.key("\x1b[B")
                time.sleep(0.05)
            if not pty.wait_for(NEW_FACT, timeout=20):
                raise RuntimeError(f"note detail did not show the fact:\n{pty.screen.text()}")
            detail_text = pty.screen.text()
            check("Enter opens the memory note detail", NEW_FACT in detail_text)
            check("memory detail projects its recorded sources", "sources:" in detail_text, detail_text)
            pty.key("\x1b")
            pty.wait_stable(0.6, 5)

            # Terminal resize keeps the memory tab painted and usable.
            pty.resize(80, 24)
            pty.wait_stable(0.8, 10)
            resized = pty.screen.text()
            check("resize to 80x24 keeps memory rows visible", "scope=global" in resized and "TUI_GLOBAL" in resized, resized)
            pty.resize(160, 48)
            pty.wait_stable(0.8, 10)
            wide = pty.screen.text()
            check("resize to 160x48 restores the full header", ("[5] 记忆" in wide or "[5] Memory" in wide) and "TUI_GLOBAL" in wide, wide)

            pty.key("\x1b")
            pty.wait_stable(0.6, 5)
            check("Esc closes the memory overlay back to the conversation", "scope=global" not in pty.screen.text(), pty.screen.text())

            # /remember explicit append through the typed command.
            pty.write("/remember TUI_TUIADDED 通过 TUI 新增的全局记忆。")
            time.sleep(0.3)
            pty.key("\r")
            if not (pty.wait_for("Memory saved", timeout=25) or pty.wait_for("记忆已保存", timeout=1)):
                raise RuntimeError(f"/remember result missing:\n{pty.screen.text()}")
            preferences = vault / "06-Memory" / "Preferences"
            added = [path for path in preferences.glob("*.md") if "TUI_TUIADDED" in path.read_text()]
            check("TUI /remember writes a global memory note through the Host", len(added) == 1, str(added))

            open_memory(pty)
            if not pty.wait_for("TUI_TUIADDED", timeout=15):
                raise RuntimeError(f"new /remember note did not appear in the list:\n{pty.screen.text()}")

            # CLI/another-process write while the Memory tab is open refreshes
            # through the Runtime change event without waiting for the 6 s fallback.
            cli_note = "TUI_CLI_FACTS\nFACT_A 喜欢茶。\nFACT_B 喜欢咖啡。"
            started = time.time()
            saved = run_cli(env, ["memory", "remember", cli_note], workspace).strip()
            cli_rel = saved.replace("Saved to memory: ", "")
            if not pty.wait_for("TUI_CLI_FACTS", timeout=10):
                raise RuntimeError(f"CLI note not refreshed into TUI:\n{pty.screen.text()}")
            elapsed = time.time() - started
            check("CLI/other-client write refreshes the open TUI memory tab via event", elapsed < 6.0, f"{elapsed:.2f}s")

            # Unmanaged external Markdown file is adopted and visible after reconcile.
            external_path = preferences / "external-tui-note.md"
            external_path.write_text("# TUI_EXTERNAL_FILE\n\n外部 Markdown 文件写入。\n")
            if not pty.wait_for("TUI_EXTERNAL_FILE", timeout=12):
                raise RuntimeError(f"external Markdown note not reflected in TUI:\n{pty.screen.text()}")
            check("external Markdown file change refreshes the open TUI memory tab", True)

            # J10: CLI hash-bound forget while the TUI memory tab is open
            # removes the row via the same change boundary.
            ext_rel = external_path.relative_to(vault).as_posix()
            ext_hash = json.loads(run_cli(env, ["memory", "show", ext_rel, "--json"], workspace))["content_hash"]
            forget_started = time.time()
            run_cli(env, ["memory", "forget", ext_rel, "--hash", ext_hash], workspace)
            deadline = time.time() + 10
            while time.time() < deadline and "TUI_EXTERNAL_FILE" in pty.screen.text():
                time.sleep(0.2)
            pty.wait_stable(0.5, 5)
            check("J10 CLI forget removes the row from the open TUI memory tab",
                  "TUI_EXTERNAL_FILE" not in pty.screen.text() and time.time() - forget_started < 6.0,
                  pty.screen.text())

            # Local filter typing owns governance letters; Enter ends editing.
            pty.key("/")
            time.sleep(0.2)
            pty.write("TUI_CLI_FACTS")
            time.sleep(0.4)
            pty.key("\r")
            pty.wait_stable(0.6, 8)
            filtered = pty.screen.text()
            check("local filter narrows the memory list without firing governance keys",
                  "TUI_CLI_FACTS" in filtered and "TUI_GLOBAL" not in filtered and "TUI_PROJECT" not in filtered, filtered)

            # Fact-level forget keeps the sibling fact in the same note.
            pty.key("f")
            if not pty.wait_for("Fact line to forget", timeout=10):
                raise RuntimeError(f"fact forget prompt did not open:\n{pty.screen.text()}")
            pty.write("FACT_B 喜欢咖啡。")
            time.sleep(0.2)
            pty.key("\r")
            if not (pty.wait_for("Forgot the selected fact", timeout=25) or pty.wait_for("fact removed", timeout=1)):
                raise RuntimeError(f"fact forget result missing:\n{pty.screen.text()}")
            note_text = (vault / cli_rel).read_text()
            check("fact-level forget removes only the named line and keeps the sibling",
                  "FACT_B" not in note_text and "FACT_A 喜欢茶。" in note_text, note_text[-300:])

            # Error recovery: correcting a missing fact reports the Host error
            # without wedging the memory tab.
            pty.key("c")
            if not pty.wait_for("Old fact line to replace", timeout=10):
                raise RuntimeError(f"correction prompt did not open:\n{pty.screen.text()}")
            pty.write("NO_SUCH_FACT_ZZZ")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("New fact line", timeout=10):
                raise RuntimeError(f"correction second prompt missing:\n{pty.screen.text()}")
            pty.write("REPLACEMENT")
            time.sleep(0.2)
            pty.key("\r")
            if not (pty.wait_for("not found", timeout=25) or pty.wait_for("no fact matching", timeout=1)):
                raise RuntimeError(f"missing-fact error not shown:\n{pty.screen.text()}")
            check("failed correction shows the Host error and the tab stays usable", True)
            pty.key("c")
            opened_again = pty.wait_for("Old fact line to replace", timeout=10)
            pty.key("\x1b")
            pty.wait_stable(0.4, 5)
            check("memory tab remains usable after a failed correction", opened_again, pty.screen.text())

            # Promote the filtered note: prefilled title -> body -> knowledge note.
            pty.key("p")
            if not pty.wait_for("Knowledge note title", timeout=10):
                raise RuntimeError(f"promote prompt did not open:\n{pty.screen.text()}")
            pty.key("\r")
            if not pty.wait_for("Knowledge body", timeout=10):
                raise RuntimeError(f"promote body prompt missing:\n{pty.screen.text()}")
            pty.write("知识正文：茶与咖啡偏好。")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("Promoted to knowledge", timeout=30):
                raise RuntimeError(f"promote result missing:\n{pty.screen.text()}")
            knowledge = list((vault / "03-Knowledge").glob("*.md")) if (vault / "03-Knowledge").is_dir() else []
            promoted_ok = any("知识正文：茶与咖啡偏好。" in path.read_text() for path in knowledge)
            archived_ok = "mkp_status: archived" in (vault / cli_rel).read_text()
            check("promote creates a knowledge note and archives the source memory", promoted_ok and archived_ok,
                  f"knowledge={[str(p) for p in knowledge]} archived={archived_ok}")

            # Clear the local filter so the rest of the tab is visible again.
            pty.key("/")
            time.sleep(0.2)
            pty.key("\x15")
            time.sleep(0.2)
            pty.key("\r")
            pty.wait_stable(0.6, 8)
            check("Ctrl+U clears the local filter", "TUI_GLOBAL" in pty.screen.text(), pty.screen.text())
        finally:
            pty.close()

        report["passed"] = True
    except Exception as error:  # noqa: BLE001
        report["error"] = f"{error}"
    finally:
        Path(EVIDENCE).parent.mkdir(parents=True, exist_ok=True)
        Path(EVIDENCE).write_text(json.dumps(report, ensure_ascii=False, indent=2))
        if temporary is not None:
            shutil.rmtree(temporary, ignore_errors=True)
    print(json.dumps({"passed": report["passed"], "checks": len(report["checks"]), "error": report.get("error"), "evidence": EVIDENCE}, ensure_ascii=False, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
