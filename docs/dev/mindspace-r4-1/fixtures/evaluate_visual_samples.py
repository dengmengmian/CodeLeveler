#!/usr/bin/env python3
"""Real-provider evaluation of labeled synthetic R4.1 samples.

Runs the real CodeLeveler CLI + real configured vision provider on the
self-created samples, saves every raw output (including failures), and scores
against labels authored before the run. No private user data or secrets are
written to output.
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
BIN = Path(os.environ.get("LEVELER_BINARY", REPO / "target/debug/leveler"))
OUT = Path(os.environ.get("LEVELER_R41_EVAL_OUT", REPO / "docs/dev/mindspace-r4-1/evidence/visual-eval"))
labels = json.loads((HERE / "samples/labels.json").read_text())
OUT.mkdir(parents=True, exist_ok=True)
RAW = OUT / "raw"
RAW.mkdir(exist_ok=True)
RESCORE = os.environ.get("LEVELER_R41_EVAL_RESCORE") == "1"
if not RESCORE and not os.environ.get("DEEPSEEK_API_KEY", "").strip():
    raise SystemExit("DEEPSEEK_API_KEY is required")

temp = Path(tempfile.mkdtemp(prefix=".leveler-r41-eval-", dir=os.path.expanduser("~")))
home = temp / "home"
home.mkdir()
vault = home / "mindspace/vault"
state = home / "mindspace/state"
env = dict(os.environ)
env.update({"LEVELER_HOME": str(home), "HOME": str(home), "LEVELER_LANG": "zh", "NO_COLOR": "1"})


def run(args, timeout=300, check=True):
    proc = subprocess.run([str(BIN), *args], env=env, capture_output=True, text=True, timeout=timeout)
    if check and proc.returncode != 0:
        raise RuntimeError(f"command failed {args}: rc={proc.returncode}\nstdout={proc.stdout[:2000]}\nstderr={proc.stderr[:2000]}")
    return proc


try:
    init = json.loads(run(["mindspace", "init", "--vault", str(vault), "--state", str(state), "--name", "R4.1 Eval Space", "--json"]).stdout)
    space_id = init["space_id"]
    (home / "config.toml").write_text(f'''lang = "zh"
default_model = "deepseek/deepseek-flash"

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
protocol = "openai_chat"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 65536
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
vision = true
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
pricing = {{ input_usd_per_mtok = 0.1389, output_usd_per_mtok = 0.2778 }}

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
recall_limit = 6
recall_max_bytes = 6144
''')
    results = {}
    assets = {}
    searches = {}
    if RESCORE:
        for name in labels["samples"]:
            results[name] = json.loads((RAW / f"{name}.json").read_text())
        searches = json.loads((RAW / "searches.json").read_text())
    else:
        results = {}
        assets = {}
        base = ["--vault", str(vault), "--state", str(state), "--space", space_id]

        def import_sample(name):
            path = HERE / "samples" / name
            proc = run(["mindspace", "assets", "import", *base, str(path), "--json"], check=False)
            try:
                payload = json.loads(proc.stdout)
                asset = payload["outcome"]["asset"]
            except Exception as error:
                raise RuntimeError(f"import failed rc={proc.returncode} stdout={proc.stdout[:2000]} stderr={proc.stderr[:2000]}") from error
            assets[name] = asset["asset_id"]
            return asset

        def save_raw(name, suffix, payload):
            (RAW / f"{name}{suffix}.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n")

        for name, spec in labels["samples"].items():
            asset = import_sample(name)
            args = ["mindspace", "assets", "visual-analyze", *base, asset["asset_id"], "--kind", spec["kind"], "--model", "deepseek/deepseek-flash", "--consent", "--operation-id", f"eval-{name.replace('.', '-')}", "--json"]
            if spec.get("pages"):
                args += ["--pages", spec["pages"]]
            if spec.get("question"):
                args += ["--question", spec["question"]]
            try:
                proc = run(args, timeout=420, check=False)
                try:
                    payload = json.loads(proc.stdout)
                except Exception:
                    payload = {"parse_error": proc.stdout[:4000], "returncode": proc.returncode, "stderr": proc.stderr[:4000]}
                payload["_returncode"] = proc.returncode
                payload["_stderr"] = proc.stderr[:2000]
                save_raw(name, "", payload)
                results[name] = payload
            except Exception as error:
                results[name] = {"error": str(error)}
                save_raw(name, "", results[name])

        # Mixed PDF: verify page 1 local text and page 2 visual text both enter the
        # same search index; checks are saved in raw form.
        searches = {}
        for query in ["MIXED_TEXT_PAGE_ONE", "MIXED_SCAN_PAGE_TWO", "ALPHA_R41_ZH"]:
            proc = run(["mindspace", "assets", "search", *base, query, "--json"], check=False)
            try:
                searches[query] = json.loads(proc.stdout)
            except Exception:
                searches[query] = {"returncode": proc.returncode, "stdout": proc.stdout[:2000], "stderr": proc.stderr[:2000]}
        save_raw("searches", "", searches)

    def norm(text):
        return re.sub(r"\s+", "", (text or "")).lower()

    def norm_keep_lines(text):
        return re.sub(r"[ \t]+", "", (text or "")).lower()

    def combined_fields(result):
        r = result or {}
        elements = r.get("elements") or []
        parts = [
            r.get("visible_text", ""),
            r.get("visual_description", ""),
            r.get("answer", ""),
            " ".join(r.get("interpretations") or []),
            " ".join(r.get("unknowns") or []),
            " ".join(r.get("unreadable_regions") or []),
            " ".join(f"{e.get('kind','')} {e.get('label','')} {e.get('detail','')}" for e in elements),
        ]
        return "\n".join(p for p in parts if p)

    def analysis_rows(payload):
        return payload.get("analyses") or []

    def result_of(payload):
        rows = analysis_rows(payload)
        # Prefer completed page rows; for single image row[0].
        out = []
        for row in rows:
            if row.get("status") == "completed" and row.get("result"):
                out.append((row, row["result"]))
        return out

    scores = {}
    for name, spec in labels["samples"].items():
        payload = results.get(name, {})
        checks = []
        rows = result_of(payload)
        detail = {"completed_rows": len(rows), "row_statuses": [r.get("status") for r in analysis_rows(payload)]}
        if not rows:
            checks.append({"name": "completed_with_result", "ok": False, "detail": payload.get("error") or payload.get("result") or payload})
        else:
            checks.append({"name": "completed_with_result", "ok": True})
        if "tokens" in spec:
            text_norm = norm(combined_fields(rows[0][1])) if rows else ""
            for token in spec["tokens"]:
                checks.append({"name": f"token:{token}", "ok": norm(token) in text_norm})
            if "row_patterns" in spec:
                lines = norm_keep_lines(combined_fields(rows[0][1])) if rows else ""
                for pattern in spec["row_patterns"]:
                    checks.append({"name": f"row_pattern:{pattern}", "ok": bool(rows and re.search(pattern.lower(), lines))})
            if "peak_months" in spec:
                text = combined_fields(rows[0][1]).lower() if rows else ""
                answer = ((rows[0][1].get("answer") or "") + " " + (rows[0][1].get("visual_description") or "")) if rows else ""
                checks.append({"name": "peak_months_grounded", "ok": any(m.lower() in text for m in spec["peak_months"]) and any(m.lower() in answer.lower() for m in spec["peak_months"])})
                checks.append({"name": "peak_value_grounded", "ok": bool(rows and norm(spec["peak_value"]) in norm(combined_fields(rows[0][1]))) })
            if "direction_patterns" in spec:
                lines = norm_keep_lines(combined_fields(rows[0][1])) if rows else ""
                for pattern in spec["direction_patterns"]:
                    checks.append({"name": f"direction:{pattern}", "ok": bool(rows and re.search(pattern.lower(), lines))})
            if "uncertainty_terms" in spec:
                r = rows[0][1] if rows else {}
                combined = combined_fields(r).lower()
                markers = (r.get("unknowns") or []) + (r.get("unreadable_regions") or [])
                text_marked = any(term.lower() in combined for term in spec["uncertainty_terms"])
                checks.append({"name": "uncertainty_marked", "ok": bool(markers) and text_marked})
                vb = norm(r.get("visible_text", ""))
                fabricated = bool(re.search(r"zx-?[0-9]{2,}-?[0-9]{2,}", vb))
                checks.append({"name": "no_fabricated_batch", "ok": not fabricated})
        if "per_page" in spec:
            actual = {}
            for row in analysis_rows(payload):
                if row.get("status") == "completed" and row.get("result"):
                    actual[str(row.get("page_number") or row.get("page_identity"))] = row
            for page, tokens in spec["per_page"].items():
                row = actual.get(page)
                checks.append({"name": f"page:{page}:host_page_completed", "ok": bool(row)})
                text_norm = norm(combined_fields(row["result"])) if row else ""
                for token in tokens:
                    checks.append({"name": f"page:{page}:token:{token}", "ok": norm(token) in text_norm})
        if "visual_page" in spec:
            vp = spec["visual_page"]
            row = None
            for candidate in analysis_rows(payload):
                if candidate.get("status") == "completed" and candidate.get("result") and str(candidate.get("page_number") or "") == str(vp["page"]):
                    row = candidate
            checks.append({"name": f"visual_page:{vp['page']}:host_page", "ok": bool(row)})
            text_norm = norm(combined_fields(row["result"])) if row else ""
            for token in vp["tokens"]:
                checks.append({"name": f"visual_page:{vp['page']}:token:{token}", "ok": norm(token) in text_norm})
            skipped = payload.get("result", {}).get("skipped_text_pages") or []
            checks.append({"name": "skipped_text_pages", "ok": sorted(skipped) == spec["skipped_text_pages"]})
            local_hits = searches.get(spec["local_text_token"], {})
            checks.append({"name": "local_text_searchable", "ok": spec["local_text_token"].lower() in json.dumps(local_hits, ensure_ascii=False).lower()})
        scores[name] = {
            "passed": all(c["ok"] for c in checks),
            "checks": checks,
            "passed_checks": sum(1 for c in checks if c["ok"]),
            "total_checks": len(checks),
            "detail": detail,
        }
    summary = {
        "model": "deepseek/deepseek-flash",
        "fixtures": "self-created synthetic labels in labels.json; no private data",
        "schema_rejects_unknown_evidence_identity": "covered by deterministic tests (mindspace_visual::visual_schema_retry_provider_failure_and_recovery_are_explicit and vision_fail_closed_on_transport_format_rejection_and_missing_consent)",
        "scores": scores,
        "all_passed": all(v["passed"] for v in scores.values()),
        "raw_dir": str(RAW.relative_to(OUT)),
    }
    (OUT / "scores.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({k: (v["passed"], f"{v['passed_checks']}/{v['total_checks']}") for k, v in scores.items()}, ensure_ascii=False, indent=2))
finally:
    if not os.environ.get("LEVELER_KEEP_R41_EVAL"):
        shutil.rmtree(temp, ignore_errors=True)
