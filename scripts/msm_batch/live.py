"""Opt-in product calls with a fresh home, real local provider and durable accounting."""
import argparse
from collections import Counter
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time

from engine import OUT, ROOT, atomic, digest, identity, run
from gateway import recorded


def install_profile(env):
    target = Path(env["LEVELER_HOME"]) / "config.toml"
    with target.open("x") as f:
        f.write(Path(env["LEVELER_MSM_CONFIG"]).read_text())
    target.chmod(0o600)


def selected_revision(binary, revision):
    status, version = run([binary, "--version"])
    if status or f"({revision[:12]})" not in version:
        raise RuntimeError("the binary must be a clean build of the selected commit")
    return version.strip()


def tally(events):
    fields = ["input_tokens", "output_tokens", "cached_input_tokens", "uncached_input_tokens",
              "reasoning_tokens"]
    result = {field: sum(e[field] for e in events) if all(e[field] is not None for e in events)
              else None for field in fields}
    result.update(requests=len(events), statuses=Counter(e["status"] for e in events),
                  http=Counter(str(e.get("http_status","no_response")) for e in events))
    return result


def probe(directory, config, binary, candidate):
    selected_revision(binary, candidate["commit"])
    with recorded(directory, config, binary, candidate, "provider", "REAL-01", 2) as (base, env, proxy):
        install_profile(env)
        code, output = run([binary, "model", "probe", proxy.config["default_model"]],
                           cwd=base / "workspace", env=env, timeout=360)
        proof = dict(code=code, text="✓ text response" in output, streaming="✓ streaming" in output)
    rows = json.loads((directory / "product.json").read_text())
    proof.update(tally(proxy.events), product_rows=len(rows), kinds=Counter(r["kind"] for r in rows))
    proof["passed"] = (code == 0 and len(proxy.events) == len(rows) > 0 and
                       all(e.get("http_status") == 200 for e in proxy.events))
    atomic(directory / "probe.json", proof)
    return proof


def capture_sources(base):
    """Read only source links in the synthetic workspace before its removal."""
    db = base / "msm/home/.leveler/mindspace/state/state.sqlite"
    if db.resolve(strict=True) != db:
        raise ValueError("unexpected capture state path")
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
        con.row_factory = sqlite3.Row
        return [dict(row) for row in con.execute("""
            SELECT n.node_id, n.path, n.current_revision_id, n.status, n.trust,
                   s.source_id, s.kind, s.evidence_level, s.status AS source_status,
                   json_extract(s.locator_json,'$.kind') AS origin,
                   json_extract(s.locator_json,'$.job_id') AS job_id,
                   json_extract(s.locator_json,'$.observation_id') AS observation_id,
                   json_extract(s.locator_json,'$.session_id') AS session_id,
                   json_extract(s.locator_json,'$.from_turn') AS from_turn,
                   json_extract(s.locator_json,'$.through_turn') AS through_turn
            FROM nodes n JOIN json_each(n.source_ids_json) link
                 JOIN sources s ON s.space_id=n.space_id AND s.source_id=link.value
            WHERE n.node_type='memory'
            ORDER BY n.node_id,s.source_id""")]


def rust_case(directory, config, binary, candidate, case, test, limit=24, sample=None):
    with recorded(directory, config, binary, candidate, "provider", case, limit) as (base, env, proxy):
        if sample:
            env["LEVELER_MSM_SAMPLE"] = json.dumps(sample, ensure_ascii=False)
        try:
            code, output = run([binary, "--ignored", "--exact", test, "--nocapture"],
                               cwd=base / "workspace", env=env, timeout=1200)
        except subprocess.TimeoutExpired as exc:
            output = exc.stdout or ""
            if isinstance(output, bytes):
                output = output.decode("utf-8", errors="replace")
            code, output = 124, output + "\nConsumer exceeded its deadline. Check the per-request ledger.\n"
        output = output.replace(proxy.token, "[local]").replace(proxy.secret, "[redacted]").replace(str(base), "[run]")
        (directory / "result.log").write_text(output)
        if case in {"REAL-17", "REAL-39"} and code == 0:
            atomic(directory / "capture-sources.json", capture_sources(base))
    evidence = dict(code=code, test=test, passed=code == 0 and "1 passed; 0 failed" in output,
                    **tally(proxy.events))
    atomic(directory / "result.json", evidence)
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, default=Path.home()/".leveler/config.toml")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--revision")
    parser.add_argument("--test", choices=["probe","explicit","dream"], required=True)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    source = identity()
    if args.revision:
        if args.test != "probe":
            parser.error("use the current source for Rust tests")
        source = {"commit": subprocess.check_output(["git", "rev-parse", args.revision+"^{commit}"],
                  cwd=ROOT, text=True).strip()}
    if args.test == "probe":
        report = probe(args.out, args.config, binary, source)
    else:
        case, test = {
            "explicit": ("REAL-04","real_provider_capture_dream_and_cross_session_recall"),
            "dream": ("REAL-21","real_provider_explicit_memory_correction_forget_external_edit_dream_and_usage")
        }[args.test]
        report = rust_case(args.out, args.config, binary, source, case, test)
    print(json.dumps(report))
    return int(not report["passed"])


if __name__ == "__main__":
    sys.exit(main())
