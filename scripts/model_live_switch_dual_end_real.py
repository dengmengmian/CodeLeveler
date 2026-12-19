#!/usr/bin/env python3
"""Real dual-end acceptance: TUI + Desktop mounted on one Session during a
live model switch across real providers.

Owns an isolated LEVELER_HOME (real provider config), a real daemon Runtime,
a real TUI in a PTY and a real Electron window (dual-end-driver) attached to the
same session. Asserts the structured model state each client projects agrees
before, during and after the switch, plus durable request/turn/workspace facts.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as base  # noqa: E402
import model_live_switch_closure_pty as closure  # noqa: E402

ROOT = HERE.parent
OUT = Path(os.environ.get(
    "LEVELER_EVIDENCE",
    str(ROOT / ".dev" / "audit" / "model-live-switching" / "evidence-closure" / "dual-end-real"),
))
OUT.mkdir(parents=True, exist_ok=True)
base.EVIDENCE = str(OUT)
closure.EVIDENCE = str(OUT)


class Desktop:
    def __init__(self, env, workspace):
        desktop = ROOT / "products/codeleveler/desktop"
        driver = desktop / "scripts/dual-end-driver.mjs"
        driver_env = dict(env)
        driver_env.update({
            "LEVELER_BINARY": base.BIN,
            "DUAL_WORKSPACE": str(workspace),
            "DUAL_OUTPUT": str(OUT),
        })
        self.proc = subprocess.Popen(
            ["node", str(driver)],
            cwd=str(desktop),
            env=driver_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.error_lines = []
        threading.Thread(target=self._drain, daemon=True).start()
        ready = self._read(timeout=180)
        if not ready.get("ok") or not ready.get("ready"):
            raise AssertionError(f"desktop not ready: {ready}\n" + "\n".join(self.error_lines[-20:]))

    def _drain(self):
        for line in self.proc.stderr:
            self.error_lines.append(line.rstrip())

    def _read(self, timeout=120.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                break
            if line.startswith("@@RESULT@@"):
                return json.loads(line[len("@@RESULT@@") :])
        raise AssertionError("desktop driver produced no result\nstderr:\n" + "\n".join(self.error_lines[-30:]))

    def command(self, **payload):
        self.proc.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        return self._read()

    def must(self, **payload):
        response = self.command(**payload)
        if not response.get("ok"):
            raise AssertionError(f"desktop command {payload} failed: {response}")
        return response

    def runtime_snapshot(self, sid):
        return self.must(cmd="runtime-snapshot", session=sid)["snapshot"]

    def close(self):
        try:
            self.command(cmd="quit")
        except Exception:
            pass
        try:
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()


def model_is(snapshot_model, ref):
    return (
        isinstance(snapshot_model, dict)
        and f"{snapshot_model.get('provider')}/{snapshot_model.get('model')}" == ref
    )


def main():
    report = base.Report("model-live-switching-dual-end-real")
    report.metrics = {}
    env = closure.real_env(short=True, default_model=closure.FIRST)
    pt = None
    desktop = None
    failed = None
    try:
        repo = Path(env.repo)
        pt = base.boot(report, env, 120, 46)
        sid = closure.wait_until(lambda: closure.pa_session_id(env), 20) or closure.latest_session(env)
        report.check("D3", "the TUI opened a session on a detached Runtime", sid is not None, str(sid))
        if not sid:
            return
        desktop = Desktop(env.env, repo)
        desktop.must(cmd="open", session=sid)
        initial = desktop.runtime_snapshot(sid)
        report.check(
            "D3",
            "both clients start on the same committed model",
            model_is(initial.get("configured_model"), closure.FIRST)
            and closure.FIRST.split("/")[-1] in closure.screen(pt),
            json.dumps({"snapshot": initial.get("configured_model"), "tui": closure.screen(pt)[-400:]}, ensure_ascii=False),
        )

        pt.write(
            "请严格按顺序执行，不要并行，也不要停下来等我确认："
            "1) 调用 shell_command 工具运行命令 `sleep 6` 并等待它执行结束；"
            "2) 依次创建 dual_01.txt、dual_02.txt、dual_03.txt、dual_04.txt，"
            "每个文件单独写入一次，内容分别为 1、2、3、4；"
            "3) 最后只回复 done。"
        )
        time.sleep(0.2)
        submit_wall = time.time()
        pt.key("\r")
        sleep_event = closure.wait_sleep_running(env, sid)
        report.check("D3", "a real tool is running on the shared session", sleep_event is not None, "")
        desktop.must(cmd="wait-busy", timeout_ms=30000)

        commit_at = closure.switch_to(pt, closure.SECOND)
        # While the tool still runs the switch stays pending in both clients.
        pending = None
        deadline = time.time() + 40
        while time.time() < deadline:
            snap = desktop.runtime_snapshot(sid)
            state = snap.get("model_switch")
            if (
                model_is(snap.get("configured_model"), closure.SECOND)
                and model_is(snap.get("model"), closure.FIRST)
                and isinstance(state, dict)
                and state.get("state") == "pending"
            ):
                pending = {"snapshot": snap, "tui_body": desktop.must(cmd="snapshot")["snapshot"]["body"]}
                break
            time.sleep(0.08)
        report.dump("D3-pending-tui", pt)
        report.check(
            "D3",
            "both clients project the committed switch as pending on the old executing model",
            pending is not None
            and "将在下一次模型请求时切换" in closure.screen(pt)
            and closure.SECOND.split("/")[-1] in pending["tui_body"],
            json.dumps(pending and pending["snapshot"].get("model_switch"), ensure_ascii=False),
        )
        if pending:
            report.check(
                "D3",
                "the structured pending state names the committed provider/model",
                model_is(pending["snapshot"]["model_switch"].get("model"), closure.SECOND),
                json.dumps(pending["snapshot"]["model_switch"], ensure_ascii=False),
            )

        # Adoption while the same turn is still running.
        adopted = None
        deadline = time.time() + 120
        while time.time() < deadline:
            snap = desktop.runtime_snapshot(sid)
            if (
                model_is(snap.get("model"), closure.SECOND)
                and snap.get("status") == "running"
                and snap.get("model_switch") is None
            ):
                adopted = {"snapshot": snap, "tui_body": desktop.must(cmd="snapshot")["snapshot"]["body"]}
                break
            time.sleep(0.08)
        report.check(
            "D3",
            "both clients observe adoption by the running turn",
            adopted is not None
            and "已切换" in closure.screen(pt)
            and closure.SECOND.split("/")[-1] in adopted["tui_body"],
            json.dumps(adopted and {"model": adopted["snapshot"].get("model"), "status": adopted["snapshot"].get("status")}, ensure_ascii=False),
        )
        report.dump("D3-adopted-tui", pt)
        end, turn = closure.wait_turn_terminal(env, sid, timeout=180)
        report.check("D3", "the shared turn completes", end is not None, str(turn))
        desktop.must(cmd="wait-idle", timeout_ms=30000)
        time.sleep(0.5)
        report.dump("D3-final-tui", pt)

        final = desktop.runtime_snapshot(sid)
        rows = closure.requests(env, sid)
        names = [closure.model_name(r) for r in rows]
        report.check(
            "D3",
            "both providers served requests inside one turn (durable ledger)",
            any(closure.model_name(r) == closure.FIRST for r in rows)
            and any(closure.model_name(r) == closure.SECOND for r in rows)
            and len(closure.turn_rows(env, sid)) == 1,
            str(names),
        )
        files_ok = all(
            (repo / f"dual_{index:02d}.txt").exists()
            and (repo / f"dual_{index:02d}.txt").read_text().strip() == str(index)
            for index in range(1, 5)
        )
        report.check("D3", "the shared turn produced the business files", files_ok, str(sorted(os.listdir(repo))))
        page = desktop.must(cmd="snapshot")["snapshot"]
        report.check(
            "D3",
            "final model state agrees across runtime snapshot, TUI and Desktop DOM",
            model_is(final.get("configured_model"), closure.SECOND)
            and model_is(final.get("model"), closure.SECOND)
            and final.get("model_switch") is None
            and closure.SECOND.split("/")[-1] in closure.screen(pt)
            and closure.SECOND.split("/")[-1] in page["body"]
            and not page.get("errors"),
            json.dumps(
                {
                    "model": final.get("model"),
                    "configured_model": final.get("configured_model"),
                    "model_switch": final.get("model_switch"),
                    "errors": page.get("errors"),
                    "tui_tail": closure.screen(pt)[-500:],
                },
                ensure_ascii=False,
            ),
        )
        first_target = min(
            (
                closure.request_start_estimate(r)
                for r in rows
                if closure.model_name(r) == closure.SECOND and closure.request_start_estimate(r)
            ),
            default=None,
        )
        terminal_events = [
            e for e in closure.events(env, sid) if e["type"] in ("turn_finished", "task_finished")
        ]
        sct_wall = closure.parse_ts(terminal_events[-1]["created_at"]) if terminal_events else None
        bct_wall = max(
            (repo / f"dual_{index:02d}.txt").stat().st_mtime
            for index in range(1, 5)
            if (repo / f"dual_{index:02d}.txt").exists()
        ) if files_ok else None
        report.metrics["D3"] = {
            "session": sid,
            "submit_wall": submit_wall,
            "bct_seconds": round(bct_wall - submit_wall, 2) if bct_wall else None,
            "bct_basis": "last required file write mtime; contents independently verified",
            "sct_seconds": round(sct_wall - submit_wall, 2) if sct_wall else None,
            "closeout_overhead_seconds": round(sct_wall - bct_wall, 2)
            if sct_wall and bct_wall and sct_wall >= bct_wall
            else None,
            "commit_wall": commit_at,
            "first_target_request_start_estimate": first_target,
            "switch_latency_seconds": round(first_target - commit_at, 2) if first_target else None,
            "pending_snapshot": pending and {
                "model": pending["snapshot"].get("model"),
                "configured_model": pending["snapshot"].get("configured_model"),
                "model_switch": pending["snapshot"].get("model_switch"),
            },
            "adopted_snapshot": adopted and {
                "model": adopted["snapshot"].get("model"),
                "configured_model": adopted["snapshot"].get("configured_model"),
                "model_switch": adopted["snapshot"].get("model_switch"),
                "status": adopted["snapshot"].get("status"),
            },
            "final_snapshot": {
                "model": final.get("model"),
                "configured_model": final.get("configured_model"),
                "model_switch": final.get("model_switch"),
                "status": final.get("status"),
            },
            "requests": [
                {
                    "turn_id": r.get("turn_id"),
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "input_tokens": r.get("input_tokens"),
                    "latency_ms": r.get("latency_ms"),
                    "created_at": r.get("created_at"),
                }
                for r in rows
            ],
            "page_errors": page.get("errors"),
        }
    except Exception as error:
        failed = error
        if desktop:
            try:
                report.dump("D3-failure-desktop", pt) if pt else None
            except Exception:
                pass
        raise
    finally:
        if desktop:
            desktop.close()
        if pt:
            pt.close()
        closure.cleanup_env(env)
        path = report.save()
        metrics_path = OUT / "metrics-dual-end-real.json"
        with open(metrics_path, "w") as fh:
            json.dump({"metrics": getattr(report, "metrics", {})}, fh, ensure_ascii=False, indent=2)
        print(f"evidence: {path}\nmetrics: {metrics_path}\nfailures: {report.failures}  blocked: {report.blocked}")
    return 1 if report.failures or failed else 0


if __name__ == "__main__":
    sys.exit(main())
