#!/usr/bin/env python3
"""B14 offline sentence ablation. Fresh runs need local macOS English and Chinese models."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import shutil
import subprocess
import sys
from time import perf_counter_ns

from engine import atomic, digest as file_digest, isolated
import retrieval
from retrieval_checkpoint import read, replay, require
import retrieval_hybrid


SWIFT = Path(__file__).with_suffix(".swift")
RAW = ("semantic.json", "replay.jsonl", "results.jsonl")


def inputs(fixture):
    notes = {n["key"]: n for n in fixture["notes"] if n["status"] == "active"}
    keys = list(dict.fromkeys((k, line) for k, n in notes.items()
                              for line in n["body"].splitlines()))
    queries = []
    for case in fixture["cases"]:
        text = case["context"] + " " + case["query"]
        # Fixed experiment only. Choose a single encoder for both sides of each comparison.
        language = "zh" if any("\u4e00" <= c <= "\u9fff" for c in text) else "en"
        allowed = [i for i, (k, _) in enumerate(keys) if retrieval.allowed(notes[k], case, True)]
        queries.append(dict(text=text, language=language, allowed=allowed))
    payload = json.dumps(dict(facts=[line for _, line in keys], queries=queries),
                         ensure_ascii=False).encode()
    return keys, queries, payload


def measure(payload):
    require(sys.platform == "darwin", "fresh measurement requires macOS")
    sandbox = shutil.which("sandbox-exec")
    compiler = shutil.which("swiftc")
    require(sandbox and compiler, "local sandbox-exec and swiftc are required")
    with isolated() as (tmp, env):
        binary = tmp / "sentences"
        subprocess.run([compiler, "-O", "-module-cache-path", tmp / "cache",
                        SWIFT.resolve(), "-o", binary], cwd=tmp, env=env, timeout=180, check=True)
        # Never retry without the network restriction or ask the OS to fetch language assets.
        result = subprocess.run([sandbox, "-p", "(version 1) (allow default) (deny network*)",
                                 binary], input=payload, cwd=tmp, env=env, stdout=subprocess.PIPE,
                                timeout=600, check=True)
        return json.loads(result.stdout), file_digest(binary)


def validate_vectors(keys, queries, semantic):
    for lang in ("english", "chinese"):
        require(semantic[lang + "Indexed"] == len(keys) and semantic[lang + "Dimension"] > 0,
                f"incomplete {lang} fact vectors")
    expected_bytes = len(keys) * (semantic["englishDimension"] + semantic["chineseDimension"]) * 8
    require(semantic["vectorBytes"] == expected_bytes, "inconsistent vector storage size")
    for query, row in zip(queries, semantic["queries"], strict=True):
        require(row["queryHasVector"] is True and row["language"] == query["language"]
                and row["allowed"] == len(query["allowed"]), "incomplete or mismatched query")
        hits = row["hits"]
        require(len(hits) <= 16 and len({h["index"] for h in hits}) == len(hits)
                and all(type(h["index"]) is int and h["index"] in query["allowed"]
                        and 0 < h["cosine"] <= 1.00000001 for h in hits),
                "invalid, repeated or out-of-scope candidate")
        require(hits == sorted(hits, key=lambda h: (-h["cosine"], h["index"]))
                and math.isfinite(row["elapsedMicros"]) and row["elapsedMicros"] >= 0,
                "invalid order or time")


def fuse(rows, keys, semantic, recorded=None):
    header = rows[0]
    require(header["max_bytes"] == 2400 and header["max_notes"] == 16, "wrong B14 budget")
    for i, (row, vector) in enumerate(zip(rows[1:-1], semantic["queries"], strict=True), 1):
        start = perf_counter_ns()
        ranked = [keys[hit["index"]] for hit in vector["hits"]]
        text = retrieval_hybrid.merge(row["rendered"], ranked, header["paths"],
                                      header["max_bytes"], header["max_notes"], header["node_ids"])
        row["rendered"] = text
        wide = sum(len(c.encode()) for c in text if not c.isascii())
        row["tokens"] = (len(text.encode()) - wide) // 4 + wide // 3
        require(len(text.encode()) <= header["max_bytes"], "over budget")
        if recorded is None:
            row["elapsed_us"] += round(vector["elapsedMicros"] + (perf_counter_ns() - start) / 1000)
        else:
            # Recompute content and scores. A prior clock reading cannot be reproduced.
            elapsed = recorded[i]["elapsed_us"]
            require(type(elapsed) is int and elapsed >= row["elapsed_us"], "invalid recorded time")
            row["elapsed_us"] = elapsed
    if recorded is not None:
        require(rows == recorded, "merged output differs from archive")


def lines(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def run(base, out, verify):
    if out:
        require(not out.exists() and not out.is_symlink(), "use a new output directory")
    identity = read(base / "identity.json")
    require(identity["dataset_sha256"] == retrieval.FROZEN and identity["worktree"] is None,
            "expected a clean frozen Host benchmark")
    replay(base, identity)
    fixture = read(base / "cases.json")
    rows = [json.loads(s.removeprefix("MSM_ROW "))
            for s in (base / "capture.log").read_text(encoding="utf-8").splitlines()
            if s.startswith("MSM_ROW ")]
    keys, queries, payload = inputs(fixture)
    payload_hash = hashlib.sha256(payload).hexdigest()
    base_hash = file_digest(base / "capture.log")
    if verify:
        saved = read(verify / "summary.json")
        require(saved["base_identity"] == identity and saved["base_log_sha256"] == base_hash
                and saved["dataset_sha256"] == retrieval.FROZEN
                and saved["sha256"]["input.json"] == payload_hash, "wrong input for archive")
        require(all(file_digest(verify / f) == saved["evidence_sha256"][f] for f in RAW),
                "changed archive data")
        semantic = read(verify / "semantic.json")
        recorded = lines(verify / "replay.jsonl")
    else:
        semantic, binary_hash = measure(payload)
        recorded = None
    validate_vectors(keys, queries, semantic)
    fuse(rows, keys, semantic, recorded)
    results = list(retrieval.score(fixture, rows))
    require(all(r["candidate_count"] <= 16 for r in results), "too many candidates")
    summary = retrieval.summarize(results)
    summary.update(dataset_sha256=retrieval.FROZEN, base_log_sha256=base_hash, base_identity=identity,
                   model_requests=0, extra_cost_usd=0,
                   vectors={k: v for k, v in semantic.items() if k != "queries"},
                   query_vector_counts={k: sum(q["language"] == k for q in queries) for k in ("en", "zh")})
    if verify:
        require(results == lines(verify / "results.jsonl")
                and all(saved[k] == v for k, v in summary.items()), "scores differ from archive")
    else:
        out.mkdir(parents=True, exist_ok=False)
        atomic(out / "semantic.json", semantic)
        for name, data in (("replay.jsonl", rows), ("results.jsonl", results)):
            with (out / name).open("x", encoding="utf-8") as stream:
                for row in data:
                    stream.write(json.dumps(row, ensure_ascii=False) + "\n")
        sources = [Path(__file__), SWIFT, Path(retrieval.__file__), Path(retrieval_hybrid.__file__)]
        hashes = {p.name: file_digest(p) for p in sources}
        hashes.update({"input.json": payload_hash, "sentence": binary_hash})
        summary.update(mode="Local English and Chinese sentence vectors, 2:1 Capture replay",
                       turn_measurement="Copied from base. No new Turn experiment.", sha256=hashes,
                       evidence_sha256={f: file_digest(out / f) for f in RAW})
        atomic(out / "summary.json", summary)
    print("Recomputed archive" if verify else "Measured offline", "Capture only",
          summary["classification"]["ANSWERABLE"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", type=Path, required=True, help="complete frozen B14 benchmark directory")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--out", type=Path, help="new directory for a local macOS measurement")
    action.add_argument("--verify", type=Path, help="recheck an existing archive without local models")
    args = parser.parse_args()
    try:
        run(args.base, args.out, args.verify)
    except (OSError, ValueError, KeyError, IndexError, TypeError, subprocess.SubprocessError) as error:
        parser.error(str(error))
