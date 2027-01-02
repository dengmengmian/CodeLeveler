#!/usr/bin/env python3
"""Cross-client journeys J05/J06/J07/J11/J17/J20 (A8, v3.2).

Real CLI binary + real TUI PTY + external Markdown filesystem changes in an
isolated sandbox. Desktop-required journeys are covered by
`mindspace-memory.mjs` real Electron evidence; this script covers external
file identity/move/delete, restart/archive/restore, project isolation and a
multi-process correction/forget journey.
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import pty_dogfood as dog  # noqa: E402

BIN = os.environ.get("LEVELER_BIN", str(ROOT / "target/debug/leveler"))
OUT = Path(os.environ.get(
    "LEVELER_JOURNEYS_EVIDENCE",
    str(ROOT / "docs/dev/msm-gsa-final-execution-v3/v3.2/evidence/cross-client-journeys.json"),
))


def main() -> int:
    base = "/Users/Shared" if sys.platform == "darwin" and os.path.isdir("/Users/Shared") else tempfile.gettempdir()
    temporary = Path(tempfile.mkdtemp(prefix="leveler-v32-journeys-", dir=base))
    report = {"scope": "real CLI + real TUI PTY + external Markdown filesystem; isolated sandbox", "journeys": {}, "checks": [], "passed": False}
    checks = report["checks"]

    def check(journey: str, name: str, ok: bool, detail: object = "") -> None:
        checks.append({"journey": journey, "name": name, "ok": bool(ok), "detail": str(detail)[:500]})
        report["journeys"].setdefault(journey, {"checks": 0, "ok": True})
        report["journeys"][journey]["checks"] += 1
        if not ok:
            report["journeys"][journey]["ok"] = False
            raise AssertionError(f"[{journey}] {name}: {detail}")

    try:
        home = temporary / "user-home"
        leveler_home = temporary / "leveler-home"
        workspace = temporary / "workspace"
        workspace_b = temporary / "workspace-b"
        vault = leveler_home / "mindspace" / "vault"
        state = leveler_home / "mindspace" / "state"
        for path in (home, leveler_home, workspace, workspace_b):
            path.mkdir(parents=True, exist_ok=True)
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
            "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
            "LANG": "en_US.UTF-8",
            "HOME": str(home),
            "USERPROFILE": str(home),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_DATA_HOME": str(home / ".local" / "share"),
            "XDG_CACHE_HOME": str(home / ".cache"),
            "XDG_STATE_HOME": str(home / ".local" / "state"),
            "LEVELER_HOME": str(leveler_home),
            "LEVELER_BINARY": BIN,
            "LEVELER_LOG": "warn",
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
        }

        def cli(args: list[str], cwd: Path | None = None, ok: bool = True) -> subprocess.CompletedProcess:
            out = subprocess.run([BIN, *args], env=env, cwd=str(cwd or workspace), capture_output=True, text=True, timeout=90)
            if ok and out.returncode != 0:
                raise RuntimeError(f"leveler {' '.join(args[:4])} failed ({out.returncode}): {out.stderr}\n{out.stdout}")
            return out

        init = json.loads(cli(["mindspace", "init", "--vault", str(vault), "--state", str(state), "--name", "Journeys", "--json"]).stdout)
        space_id = init["space_id"]
        (leveler_home / "config.toml").write_text(f'''lang = "en"
default_model = "fixture/m"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:9"
api_key = "test-only"

[models.m]
provider = "fixture"
model_id = "m"
context_window = 131072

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
''')
        os.chmod(leveler_home / "config.toml", 0o600)

        # ---- J05: external rename keeps stable note/fact identity
        saved = cli(["memory", "remember", "JOURNEY_GLOBAL 外部改名仍应保留身份。"]).stdout.strip()
        global_rel = saved.replace("Saved to memory: ", "")
        before = json.loads(cli(["memory", "inspect", global_rel, "--json"]).stdout)
        old_abs = vault / global_rel
        renamed_rel = "06-Memory/Preferences/journey-renamed.md"
        os.rename(old_abs, vault / renamed_rel)
        reconciled = json.loads(cli(["mindspace", "reconcile", "--vault", str(vault), "--state", str(state), "--json"]).stdout)
        after = json.loads(cli(["memory", "inspect", renamed_rel, "--json"]).stdout)
        renamed_text = (vault / renamed_rel).read_text()
        check("J05", "external rename preserves node_id and content", after["node_id"] == before["node_id"] and "JOURNEY_GLOBAL" in renamed_text, {"before": before["node_id"], "after": after["node_id"]})
        listed_paths = [item["path"] for item in json.loads(cli(["memory", "list", "--json"]).stdout)]
        check("J05", "renamed note is listed at the new path only", renamed_rel in listed_paths and global_rel not in listed_paths, listed_paths)
        searched = json.loads(cli(["memory", "search", "JOURNEY_GLOBAL", "--json"]).stdout)
        check("J05", "search finds the note under its new path", any(hit["path"] == renamed_rel for hit in searched), searched)

        # ---- J06: external move across scopes revalidates scope
        project_dirs = [p.name for p in (vault / "06-Memory" / "Projects").iterdir() if p.is_dir()] if (vault / "06-Memory" / "Projects").is_dir() else []
        if not project_dirs:
            cli(["memory", "remember", "--scope", "project", "--category", "preferences", "JOURNEY_PROJECT 项目范围基准记忆。"])
            project_dirs = [p.name for p in (vault / "06-Memory" / "Projects").iterdir() if p.is_dir()]
        project_key = project_dirs[0]
        moved_rel = f"06-Memory/Projects/{project_key}/Preferences/journey-moved.md"
        (vault / moved_rel).parent.mkdir(parents=True, exist_ok=True)
        os.rename(vault / renamed_rel, vault / moved_rel)
        json.loads(cli(["mindspace", "reconcile", "--vault", str(vault), "--state", str(state), "--json"]).stdout)
        moved = json.loads(cli(["memory", "inspect", moved_rel, "--json"]).stdout)
        global_scope = json.loads(cli(["memory", "list", "--scope", "global", "--json"]).stdout)
        project_scope = json.loads(cli(["memory", "list", "--scope", "project", "--json"]).stdout)
        check("J06", "external move keeps node identity but re-derives scope from path",
              moved["node_id"] == before["node_id"] and all(item["path"] != moved_rel for item in global_scope)
              and any(item["path"] == moved_rel for item in project_scope),
              {"node": moved["node_id"], "global": [i["path"] for i in global_scope], "project": [i["path"] for i in project_scope]})
        check("J06", "project scope inspect matches the new path", next(iter(moved["scope"])) == "project", moved["scope"])

        # ---- J07: external delete stops recall
        os.remove(vault / moved_rel)
        json.loads(cli(["mindspace", "reconcile", "--vault", str(vault), "--state", str(state), "--json"]).stdout)
        after_delete = json.loads(cli(["memory", "search", "JOURNEY_GLOBAL", "--json"]).stdout)
        listed_after_delete = json.loads(cli(["memory", "list", "--json"]).stdout)
        deleted_entries = [item for item in listed_after_delete if item["path"] == moved_rel]
        check("J07", "external delete stops recall and leaves no active list entry",
              after_delete == [] and all(item.get("state") == "deleted" for item in deleted_entries),
              {"search": after_delete, "deleted_entry": deleted_entries})

        # ---- J11: archive, restart (new process + TUI), restore
        project_note = next(item["path"] for item in json.loads(cli(["memory", "list", "--scope", "project", "--json"]).stdout))
        cli(["memory", "archive", project_note])
        archived_list = json.loads(cli(["memory", "list", "--state", "archived", "--json"]).stdout)
        check("J11", "archive persists across a fresh process", any(item["path"] == project_note for item in archived_list), archived_list)
        pty = dog.Pty([BIN, "--repo", str(workspace), "tui", "--auto-approve", "--in-process", "--permission", "full-access"], env, 120, 36)
        try:
            if not (pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60)):
                raise RuntimeError("TUI never painted")
            pty.write("/memory")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("scope=all", timeout=30):
                raise RuntimeError(f"TUI memory did not load:\n{pty.screen.text()}")
            pty.wait_stable(0.8, 15)
            # Filter to the archived note path stem and assert it renders as archived.
            pty.key("/")
            time.sleep(0.2)
            stem = Path(project_note).stem[:12]
            pty.write(stem)
            time.sleep(0.4)
            pty.key("\r")
            pty.wait_stable(0.6, 8)
            tui_text = pty.screen.text()
            check("J11", "a fresh TUI process shows the archived state", "archived" in tui_text and stem in tui_text, tui_text)
        finally:
            pty.close()
        cli(["memory", "restore", project_note])
        restored_list = json.loads(cli(["memory", "list", "--state", "active", "--json"]).stdout)
        check("J11", "restore after restart returns the note to active",
              any(item["path"] == project_note for item in restored_list), restored_list)

        # ---- J09: TUI operates table-row facts through the real Host authority
        table_rel = cli(["memory", "remember", "JOURNEY_TABLE 项目价值\nJOURNEY_TABLE_HEADER\n| 项目 | 值 |\n| --- | --- |\n| 预算 | 1000 元 |\n| 负责人 | 张三 |"]).stdout.strip().replace("Saved to memory: ", "")
        pty = dog.Pty([BIN, "--repo", str(workspace), "tui", "--auto-approve", "--in-process", "--permission", "full-access"], env, 120, 36)
        try:
            if not (pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60)):
                raise RuntimeError("TUI never painted")
            pty.write("/memory")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("scope=all", timeout=30):
                raise RuntimeError(f"TUI memory did not load:\n{pty.screen.text()}")
            pty.wait_stable(0.8, 15)
            pty.key("/")
            time.sleep(0.2)
            pty.write("JOURNEY_TABLE")
            time.sleep(0.4)
            pty.key("\r")
            pty.wait_stable(0.6, 8)
            pty.key("c")
            if not pty.wait_for("Old fact line to replace", timeout=10):
                raise RuntimeError(f"table correction prompt missing:\n{pty.screen.text()}")
            pty.write("预算 | 1000 元")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("New fact line", timeout=10):
                raise RuntimeError(f"table correction second prompt missing:\n{pty.screen.text()}")
            pty.write("预算 | 2000 元")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("Corrected fact in", timeout=25):
                raise RuntimeError(f"table correction result missing:\n{pty.screen.text()}")
            table_text = (vault / table_rel).read_text()
            check("J09", "TUI fact correction updates only the targeted table row",
                  "| 预算 | 2000 元 |" in table_text and "| 负责人 | 张三 |" in table_text and "| 项目 | 值 |" in table_text, table_text[-300:])
            pty.wait_for("2000 元", timeout=10)
            pty.wait_stable(0.8, 10)
            pty.key("f")
            if not pty.wait_for("Fact line to forget", timeout=10):
                raise RuntimeError(f"table forget prompt missing:\n{pty.screen.text()}")
            pty.write("| 负责人 | 张三 |")
            time.sleep(0.2)
            pty.key("\r")
            if not (pty.wait_for("Forgot the selected fact", timeout=25) or pty.wait_for("fact removed", timeout=1)):
                raise RuntimeError(f"table forget result missing:\n{pty.screen.text()}")
            table_text = (vault / table_rel).read_text()
            check("J09", "TUI fact forget removes only the targeted table row",
                  "张三" not in table_text and "| 预算 | 2000 元 |" in table_text and "| 项目 | 值 |" in table_text, table_text[-300:])
        finally:
            pty.close()

        # ---- J15: two real processes concurrently correcting the same fact
        cas_rel = cli(["memory", "remember", "JOURNEY_CAS 主题\nJOURNEY_CAS_A 旧值。\nJOURNEY_CAS_B 保持。"]).stdout.strip().replace("Saved to memory: ", "")
        cas_old = "JOURNEY_CAS_A 旧值。"
        procs = [
            subprocess.Popen([BIN, "memory", "correct", cas_rel, "--fact", cas_old, "--new", f"JOURNEY_CAS_A 值{label}。", "--json"], env=env, cwd=str(workspace), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            for label in ("一", "二")
        ]
        results = [(proc.wait(timeout=60), proc.stdout.read(), proc.stderr.read()) for proc in procs]
        successes = [r for r in results if r[0] == 0]
        cas_text = (vault / cas_rel).read_text()
        cas_values = [value for value in ("JOURNEY_CAS_A 值一。", "JOURNEY_CAS_A 值二。") if value in cas_text]
        check("J15", "concurrent same-fact correction applies exactly once and preserves sibling",
              len(successes) == 1 and len(cas_values) == 1 and "JOURNEY_CAS_B 保持。" in cas_text and "旧值" not in cas_text,
              {"results": [(r[0], r[1][:120], r[2][:120]) for r in results], "values": cas_values})

        # ---- J17: Project A / B isolation with two real workspace contexts
        b_saved = cli(["memory", "remember", "--scope", "project", "--category", "decisions", "JOURNEY_PROJ_B 项目 B 的私有决策。"], cwd=workspace_b, ok=False)
        if b_saved.returncode == 0:
            b_rel = b_saved.stdout.strip().replace("Saved to memory: ", "")
            from_a = json.loads(cli(["memory", "list", "--scope", "project", "--json"], cwd=workspace).stdout)
            from_b = json.loads(cli(["memory", "list", "--scope", "project", "--json"], cwd=workspace_b).stdout)
            search_b_from_a = json.loads(cli(["memory", "search", "JOURNEY_PROJ_B", "--json"], cwd=workspace).stdout)
            search_a_from_b = json.loads(cli(["memory", "search", "JOURNEY_PROJECT", "--json"], cwd=workspace_b).stdout)
            check("J17", "project B write stays invisible to workspace A",
                  all(item["path"] != b_rel for item in from_a) and search_b_from_a == [], {"from_a": [i["path"] for i in from_a], "search": search_b_from_a})
            check("J17", "workspace B sees its own project note and not project A",
                  any(item["path"] == b_rel for item in from_b) and search_a_from_b == [], {"from_b": [i["path"] for i in from_b], "search": search_a_from_b})
        else:
            report["journeys"]["J17"] = {"checks": 0, "ok": False, "redirect": "project B workspace could not write through this CLI path", "stderr": b_saved.stderr[:200]}

        # ---- J20: multi-process correct -> TUI view -> CLI forget -> restart TUI
        multi_saved = cli(["memory", "remember", "JOURNEY_MULTI 主题\nJOURNEY_MULTI_A 第一条事实。\nJOURNEY_MULTI_B 第二条事实。"]).stdout.strip()
        multi_rel = multi_saved.replace("Saved to memory: ", "")
        cli(["memory", "correct", multi_rel, "--fact", "JOURNEY_MULTI_A 第一条事实。", "--new", "JOURNEY_MULTI_A 修正后的第一条事实。", "--json"])
        shown = json.loads(cli(["memory", "show", multi_rel, "--json"]).stdout)
        pty = dog.Pty([BIN, "--repo", str(workspace), "tui", "--auto-approve", "--in-process", "--permission", "full-access"], env, 120, 36)
        try:
            if not (pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60)):
                raise RuntimeError("TUI never painted")
            pty.write("/memory")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("scope=all", timeout=30):
                raise RuntimeError(f"TUI memory did not load:\n{pty.screen.text()}")
            pty.wait_stable(0.8, 15)
            pty.key("/")
            time.sleep(0.2)
            pty.write("JOURNEY_MULTI")
            time.sleep(0.4)
            pty.key("\r")
            pty.wait_stable(0.6, 8)
            if not pty.wait_for("JOURNEY_MULTI", timeout=15):
                raise RuntimeError(f"TUI memory did not load:\n{pty.screen.text()}")
            # Filter narrows to the note; Enter opens its detail.
            pty.key("\r")
            pty.wait_for("mkp_status: active", timeout=15)
            check("J20", "TUI detail shows supersedes history link in frontmatter", "type: supersedes" in pty.screen.text(), pty.screen.text()[-400:])
            for _ in range(12):
                pty.key("\x1b[B")
                time.sleep(0.05)
            if not pty.wait_for("修正后的第一条事实", timeout=20):
                raise RuntimeError(f"TUI detail did not show the corrected fact:\n{pty.screen.text()}")
            check("J20", "corrected fact from CLI is visible in a real TUI detail", True)
            pty.key("\x1b")
            pty.wait_stable(0.5, 5)
        finally:
            pty.close()
        fresh = json.loads(cli(["memory", "show", multi_rel, "--json"]).stdout)
        cli(["memory", "forget", multi_rel, "--hash", fresh["content_hash"], "--fact", "JOURNEY_MULTI_B 第二条事实。"])
        text_after = (vault / multi_rel).read_text()
        check("J20", "CLI fact forget keeps the corrected sibling fact",
              "修正后的第一条事实" in text_after and "JOURNEY_MULTI_B" not in text_after, text_after[-300:])
        pty = dog.Pty([BIN, "--repo", str(workspace), "tui", "--auto-approve", "--in-process", "--permission", "full-access"], env, 120, 36)
        try:
            if not (pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60)):
                raise RuntimeError("TUI never painted")
            pty.write("/memory")
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("scope=all", timeout=30):
                raise RuntimeError(f"TUI memory did not load:\n{pty.screen.text()}")
            pty.wait_stable(0.8, 15)
            pty.key("/")
            time.sleep(0.2)
            pty.write("JOURNEY_MULTI")
            time.sleep(0.4)
            pty.key("\r")
            pty.wait_stable(0.6, 8)
            if not pty.wait_for("JOURNEY_MULTI", timeout=15):
                raise RuntimeError(f"TUI memory did not load:\n{pty.screen.text()}")
            pty.key("\r")
            pty.wait_for("mkp_status: active", timeout=15)
            for _ in range(12):
                pty.key("\x1b[B")
                time.sleep(0.05)
            if not pty.wait_for("修正后的第一条事实", timeout=20):
                raise RuntimeError(f"restarted TUI detail missing corrected fact:\n{pty.screen.text()}")
            detail = pty.screen.text()
            check("J20", "after restart TUI recalls the corrected fact and not the forgotten one",
                  "修正后的第一条事实" in detail and "JOURNEY_MULTI_B" not in detail, detail)
        finally:
            pty.close()

        check("J20", "space state remains readable after restarts", json.loads(cli(["memory", "status", "--json"]).stdout).get("enabled") is True, "")
        report["passed"] = all(entry.get("ok") for entry in report["journeys"].values())
    except Exception as error:  # noqa: BLE001
        report["error"] = f"{error}"
        report["passed"] = False
    finally:
        OUT.parent.mkdir(parents=True, exist_ok=True)
        OUT.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
        shutil.rmtree(temporary, ignore_errors=True)
    print(json.dumps({"passed": report["passed"], "journeys": {k: (v.get("ok"), v.get("checks")) for k, v in report["journeys"].items()}, "checks": len(checks), "error": report.get("error"), "evidence": str(OUT)}, ensure_ascii=False, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
