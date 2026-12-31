#!/usr/bin/env python3
"""Real-binary CLI acceptance for unified memory + MindSpace commands (A7).

Runs the built `leveler` binary in an isolated HOME/LEVELER_HOME/Vault/state
sandbox (non-ephemeral workspace so project scope is exercised), verifies exit
codes, JSON contracts and real Vault file state for every memory command and
the core MindSpace commands.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = os.environ.get("LEVELER_BIN", str(ROOT / "target/debug/leveler"))
OUT = Path(os.environ.get(
    "LEVELER_CLI_MEMORY_EVIDENCE",
    str(ROOT / "docs/dev/msm-gsa-final-execution-v3/v3.2/evidence/cli-memory-acceptance.json"),
))


def main() -> int:
    base = "/Users/Shared" if sys.platform == "darwin" and os.path.isdir("/Users/Shared") else tempfile.gettempdir()
    temporary = Path(tempfile.mkdtemp(prefix="leveler-v32-cli-memory-", dir=base))
    checks: list[dict] = []
    report = {"scope": "real CLI binary on isolated HOME/LEVELER_HOME/Vault/state/workspace", "checks": checks, "passed": False}
    try:
        home = temporary / "user-home"
        leveler_home = temporary / "leveler-home"
        workspace = temporary / "workspace"
        vault = leveler_home / "mindspace" / "vault"
        state = leveler_home / "mindspace" / "state"
        for path in (home, leveler_home, workspace):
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
        }

        def cli(*args: str, ok: bool = True) -> subprocess.CompletedProcess:
            out = subprocess.run([BIN, *args], env=env, cwd=str(workspace), capture_output=True, text=True, timeout=90)
            if ok and out.returncode != 0:
                raise RuntimeError(f"leveler {' '.join(args[:4])} failed ({out.returncode}): {out.stderr}\n{out.stdout}")
            return out

        def check(name: str, ok: bool, detail: object = "") -> None:
            checks.append({"name": name, "ok": bool(ok), "detail": str(detail)[:500]})
            if not ok:
                raise AssertionError(f"{name}: {detail}")

        init = json.loads(cli("mindspace", "init", "--vault", str(vault), "--state", str(state), "--name", "CLI Matrix", "--json").stdout)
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

        # status / remember / list
        status = json.loads(cli("memory", "status", "--json").stdout)
        check("memory status reports active rollout and enabled backend",
              status.get("rollout") == "active" and status.get("enabled") is True, status)
        saved = cli("memory", "remember", "CLI_A 用户偏好茶。").stdout.strip()
        global_rel = saved.replace("Saved to memory: ", "")
        check("memory remember writes global note under 06-Memory", global_rel.startswith("06-Memory/") and (vault / global_rel).is_file(), saved)
        project_saved = cli("memory", "remember", "--scope", "project", "--category", "decisions", "CLI_P 项目决策：使用 Rust。").stdout.strip()
        project_rel = project_saved.replace("Saved to memory: ", "")
        check("memory remember --scope project writes project scope", "/Projects/workspace-" in project_rel and (vault / project_rel).is_file(), project_saved)
        listed = json.loads(cli("memory", "list", "--json").stdout)

        def scope_kind(item: dict) -> str:
            value = item["scope"]
            return value if isinstance(value, str) else next(iter(value))

        check("memory list returns both notes with derived scopes",
              len(listed) == 2 and {scope_kind(item) for item in listed} == {"global", "project"}, listed)
        global_listed = json.loads(cli("memory", "list", "--scope", "global", "--json").stdout)
        check("memory list --scope global filters correctly", len(global_listed) == 1 and global_listed[0]["path"] == global_rel, global_listed)

        # show / inspect / search
        shown = json.loads(cli("memory", "show", global_rel, "--json").stdout)
        content_hash = shown["content_hash"]
        check("memory show --json returns content and stable hash", "CLI_A 用户偏好茶。" in shown["content"] and len(content_hash) == 64, content_hash)
        raw_show = cli("memory", "show", global_rel)
        check("memory show prints raw Markdown and the hash on stderr",
              "mkp_node:" in raw_show.stdout and content_hash in raw_show.stderr, raw_show.stderr)
        inspected = json.loads(cli("memory", "inspect", global_rel, "--json").stdout)
        inspected_scope = inspected["scope"] if isinstance(inspected["scope"], str) else next(iter(inspected["scope"]))
        check("memory inspect exposes node id/scope/state/sources",
              inspected_scope == "global" and inspected["state"] == "active" and inspected["sources"], inspected)
        searched = json.loads(cli("memory", "search", "CLI_A", "--json").stdout)
        check("memory search ranks the matching note first",
              searched and searched[0]["path"] == global_rel and "CLI_A" in searched[0]["excerpt"], searched)

        # correct / update
        corrected = json.loads(cli("memory", "correct", global_rel, "--fact", "CLI_A 用户偏好茶。", "--new", "CLI_A 用户偏好咖啡。", "--json").stdout)
        note_text = (vault / global_rel).read_text()
        check("memory correct replaces one fact line and keeps identity",
              corrected.get("status") == "applied" and "CLI_A 用户偏好咖啡。" in note_text and "用户偏好茶。" not in note_text, corrected)
        updated = cli("memory", "update", global_rel, "--content", "CLI_A 用户偏好更新后的正文。")
        check("memory update replaces body with frontmatter preserved",
              "CLI_A 用户偏好更新后的正文。" in (vault / global_rel).read_text() and "mkp_node:" in (vault / global_rel).read_text(), updated.stdout)

        # archive / restore
        cli("memory", "archive", global_rel)
        check("memory archive sets mkp_status archived", "mkp_status: archived" in (vault / global_rel).read_text(), "")
        cli("memory", "restore", global_rel)
        check("memory restore sets mkp_status active", "mkp_status: active" in (vault / global_rel).read_text(), "")

        # dream controls / reindex
        dream = json.loads(cli("memory", "dream", "--status", "--json").stdout)
        check("memory dream --status returns structured state", "paused" in dream and "running" in dream, dream)
        cli("memory", "dream", "--pause")
        paused = json.loads(cli("memory", "dream", "--status", "--json").stdout)
        check("memory dream --pause persists paused", paused.get("paused") is True, paused)
        cli("memory", "dream", "--resume")
        resumed = json.loads(cli("memory", "dream", "--status", "--json").stdout)
        check("memory dream --resume clears paused", resumed.get("paused") is False, resumed)
        reindexed = json.loads(cli("memory", "reindex", "--json").stdout)
        check("memory reindex reports ok", reindexed.get("ok") is True and "Rebuilt" in reindexed.get("message", ""), reindexed)

        # promote
        promoted = json.loads(cli("memory", "promote", project_rel, "--title", "CLI 项目知识", "--content", "项目决策知识正文。", "--json").stdout)
        knowledge = list((vault / "03-Knowledge").glob("*.md")) if (vault / "03-Knowledge").is_dir() else []
        archived_ok = "mkp_status: archived" in (vault / project_rel).read_text()
        check("memory promote writes knowledge note and archives source",
              any("项目决策知识正文。" in path.read_text() for path in knowledge) and archived_ok, f"{promoted} {[str(p) for p in knowledge]}")

        # fact-level forget on a multi-fact note
        multi = cli("memory", "remember", "CLI_MULTI 主题\nCLI_MF_ONE 第一条事实。\nCLI_MF_TWO 第二条事实。").stdout.strip()
        multi_rel = multi.replace("Saved to memory: ", "")
        multi_show = json.loads(cli("memory", "show", multi_rel, "--json").stdout)
        cli("memory", "forget", multi_rel, "--hash", multi_show["content_hash"], "--fact", "CLI_MF_TWO 第二条事实。")
        multi_text = (vault / multi_rel).read_text()
        check("memory forget --fact removes only the named line",
              "CLI_MF_ONE 第一条事实。" in multi_text and "CLI_MF_TWO" not in multi_text, multi_text[-300:])
        # whole-note forget with hash bound from a fresh show
        fresh = json.loads(cli("memory", "show", global_rel, "--json").stdout)
        cli("memory", "forget", global_rel, "--hash", fresh["content_hash"])
        listed_after = [item["path"] for item in json.loads(cli("memory", "list", "--json").stdout)]
        check("memory forget removes the note and it leaves list", not (vault / global_rel).exists() and global_rel not in listed_after, listed_after)

        # negative paths keep real exit codes
        bot_scope = cli("memory", "remember", "--scope", "bot", "CLI_BOT 不应写入", ok=False)
        check("memory remember --scope bot fails without Bot session", bot_scope.returncode != 0 and "Bot" in bot_scope.stderr, bot_scope.stderr)
        missing = cli("memory", "correct", multi_rel, "--fact", "NO_SUCH_FACT", "--new", "X", ok=False)
        check("memory correct missing fact exits non-zero", missing.returncode != 0, missing.stderr)

        # migrate preview on an absent legacy store
        migration = json.loads(cli("memory", "migrate", "--preview", "--json").stdout)
        check("memory migrate --preview reports absent legacy store without writing",
              migration.get("present") is False and migration.get("entries") == [], migration)

        # mindspace core commands
        ms = ["--vault", str(vault), "--state", str(state)]
        ms_status = json.loads(cli("mindspace", "status", *ms, "--json").stdout)
        check("mindspace status reports initialized/ready", ms_status.get("initialized") is True and ms_status.get("index_status") == "ready", ms_status)
        reconciled = json.loads(cli("mindspace", "reconcile", *ms, "--json").stdout)
        check("mindspace reconcile reports zero parse/identity errors",
              reconciled.get("parse_errors") == 0 and reconciled.get("identity_conflicts") == 0, reconciled)
        rebuilt = json.loads(cli("mindspace", "rebuild-index", *ms, "--json").stdout)
        check("mindspace rebuild-index reports indexed nodes",
              isinstance(rebuilt.get("indexed_nodes"), int) and rebuilt["indexed_nodes"] >= 4, rebuilt)
        health = json.loads(cli("mindspace", "health", *ms, "--json").stdout)
        check("mindspace health reports ok", health.get("status") == "ok", health)
        found = json.loads(cli("mindspace", "search", "CLI_MF_ONE", *ms, "--json").stdout)
        found_results = found.get("results", found) if isinstance(found, dict) else found
        check("mindspace search finds the fact note", any("CLI_MF_ONE" in json.dumps(item, ensure_ascii=False) for item in found_results), found)
        nodes = json.loads(cli("mindspace", "notes", "list", *ms, "--json").stdout)
        check("mindspace notes list returns current notes", len(nodes.get("items", nodes)) >= 1 if isinstance(nodes, dict) else len(nodes) >= 1, str(nodes)[:200])
        observations = json.loads(cli("mindspace", "observations", *ms, "--json").stdout)
        check("mindspace observations returns a JSON list", isinstance(observations, (list, dict)), str(observations)[:120])

        # isolation
        default_vault = home / "Documents" / "leveler-mindspace"
        check("isolated run never creates the default vault under HOME", not default_vault.exists(), str(default_vault))
        report["space_id"] = space_id
        report["passed"] = True
    except Exception as error:  # noqa: BLE001
        report["error"] = f"{error}"
    finally:
        OUT.parent.mkdir(parents=True, exist_ok=True)
        OUT.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
        shutil.rmtree(temporary, ignore_errors=True)
    print(json.dumps({"passed": report["passed"], "checks": len(checks), "error": report.get("error"), "evidence": str(OUT)}, ensure_ascii=False, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
