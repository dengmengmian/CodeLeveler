"""R3 offline ablation on frozen synthetic data only (macOS, local word vectors)."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
from time import perf_counter_ns

from engine import atomic, digest as file_digest, isolated
from retrieval import FROZEN, CAPTURE, allowed, blocks, digest, generate, score, summarize


def tokens(text):
    return re.findall("[a-z]+", text.lower())


def vectors(dataset, out):
    facts = {}
    for note in dataset["notes"]:
        if note["status"] == "active":
            for line in note["body"].splitlines():
                facts[(note["key"], line)] = tokens(line)
    keys = list(facts)
    queries = []
    for case in dataset["cases"]:
        accessible = {n["key"] for n in dataset["notes"] if allowed(n, case, True)}
        queries.append(dict(words=tokens(case["context"] + " " + case["query"]),
                            allowed=[i for i, (key, _) in enumerate(keys) if key in accessible]))
    payload = json.dumps({"facts": list(facts.values()), "queries": queries})
    with isolated() as (tmp, env):
        binary = Path(tmp) / "vectors"
        subprocess.run(["swiftc", "-O", "-module-cache-path", tmp,
                        Path(__file__).resolve().with_name("retrieval_word_vectors.swift"), "-o", binary],
                       cwd=tmp, env=env, timeout=180, check=True)
        result = subprocess.run([binary], cwd=tmp, input=payload, text=True, env=env,
                                stdout=subprocess.PIPE, check=True, timeout=180)
    atomic(out / "semantic.json", json.loads(result.stdout))
    return keys, json.loads(result.stdout)


def merge(lexical, semantic, paths, budget, max_notes, node_ids=None):
    # Compare within the same prompt byte ceiling. Keep lexical ties stable.
    by_path = {p: k for k, p in paths.items()}
    if node_ids:
        by_path.update({node_id: key for key, node_id in node_ids.items()})
    candidates = [(key, line.split("] ", 1)[1]) for key, text in blocks(lexical, CAPTURE, by_path)
                  for line in text.splitlines() if line.startswith("    - [cand-")]
    merged = []
    while candidates or semantic:
        merged.extend(candidates[:2])
        del candidates[:2]
        if semantic:
            merged.append(semantic.pop(0))
    chosen = {}
    for key, line in merged:
        if key not in chosen and len(chosen) == max_notes:
            continue
        if key in chosen and (line in chosen[key] or len(chosen[key]) >= 12):
            continue
        chosen.setdefault(key, []).append(line)
    text = ""
    for i, (key, lines) in enumerate(chosen.items(), 1):
        path = paths[key]
        parts = path.split("/")
        segments = []
        for identifier, label in (("Bots", "bot"), ("Projects", "project")):
            if identifier in parts:
                segments.append(f"{label}:{parts[parts.index(identifier) + 1]}")
        scope = "/".join(segments) or "global"
        locator = f"node_id={node_ids[key]}" if node_ids else path
        chunk = f"- [cand-{i}] {scope} {locator}\n"
        for j, line in enumerate(lines, 1):
            entry = f"    - [cand-{i}.{j}] {line[:200]}\n"
            if len((text + chunk + entry).encode()) > budget:
                if j == 1:
                    chunk = ""
                break
            chunk += entry
        text += chunk
    return text


def run(out, base):
    dataset = generate()
    if digest(dataset) != FROZEN or digest(json.loads((base / "cases.json").read_text())) != FROZEN:
        raise ValueError("unexpected dataset")
    out.mkdir(parents=True, exist_ok=False)
    rows = [json.loads(s.removeprefix("MSM_ROW ")) for s in (base / "capture.log").read_text().splitlines()
            if s.startswith("MSM_ROW ")]
    header = rows[0]
    identity = json.loads((base / "identity.json").read_text())
    if identity["dataset_sha256"] != FROZEN:
        raise ValueError("base identity mismatch")
    keys, vectors_out = vectors(dataset, out)
    for row, semantic in zip(rows[1:-1], vectors_out.pop("queries"), strict=True):
        start = perf_counter_ns()
        ranked = [keys[h["index"]] for h in semantic["hits"]]
        text = merge(row["rendered"], ranked, header["paths"], header["max_bytes"], header["max_notes"],
                     header.get("node_ids"))
        row["rendered"] = text
        wide = sum(len(c.encode()) for c in text if not c.isascii())
        row["tokens"] = (len(text.encode()) - wide) // 4 + wide // 3
        row["elapsed_us"] += round(semantic["elapsedMicros"] + (perf_counter_ns() - start) / 1000)
    with (out / "replay.jsonl").open("w") as stream:
        for row in rows:
            stream.write(json.dumps(row, ensure_ascii=False) + "\n")
    scored = list(score(dataset, rows))
    with (out / "results.jsonl").open("w") as stream:
        for row in scored:
            stream.write(json.dumps(row, ensure_ascii=False) + "\n")
    summary = summarize(scored)
    summary.update(model_requests=0, extra_cost_usd=0, base=str(base.name), vectors=vectors_out,
                   dataset_sha256=FROZEN, mode="macOS en word centroid + 2:1 interleaving, offline replay",
                   binary_sha256=identity["binary_sha256"], base_log_sha256=file_digest(base / "capture.log"),
                   replay_sha256=file_digest(Path(__file__)),
                   swift_sha256=file_digest(Path(__file__).with_name("retrieval_word_vectors.swift")))
    atomic(out / "summary.json", summary)
    print(f"R3 hybrid recall {summary['answerable_recall']:.4f}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--base", type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("optional R3 replay requires local macOS NaturalLanguage resources")
    run(args.out, args.base)
