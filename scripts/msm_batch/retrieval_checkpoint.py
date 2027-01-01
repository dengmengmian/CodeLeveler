"""Import a complete B14 run after replaying the frozen evaluator on raw Host output."""
import argparse
import json
from pathlib import Path
import re
import shutil
import tempfile

from engine import ROOT, atomic, digest, identity
import retrieval
from run_validation import Journal, SUITES, valid


FILES = ("build.log", "capture.log", "cases.json", "identity.json", "results.jsonl",
         "source.json", "summary.json")
SOURCES = {
    "Cargo.lock", "scripts/msm_batch/retrieval.py", "scripts/msm_batch/retrieval_cases.py",
    *("products/codeleveler/leveler-app/src/" + f for f in (
        "lib.rs", "memory/mod.rs", "mindspace/mod.rs", "mindspace/memory.rs",
        "mindspace/memory/retrieval_benchmark.rs", "mindspace/recall.rs")),
    *("capabilities/leveler-mindspace/src/" + f for f in ("index.rs", "state.rs", "service.rs")),
}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def verify_build(source, stamp, checkout, binary):
    candidate = identity(checkout)
    require(candidate["worktree"] is None and candidate == source["candidate"],
            "candidate is dirty or does not match source evidence")
    require(stamp.keys() == candidate.keys() | {
        "dataset_sha256", "binary_sha256", "binary", "scorer_sha256"}, "invalid stamp fields")
    require(all(stamp.get(k) == v for k, v in candidate.items()), "evaluator checkout mismatch")
    build = source["build_stamp"]
    require(dict(build, worktree=None) == stamp, "build identity differs from evaluator")
    require(build["worktree"] is None or bool(source["other_tool_changes"]),
            "missing build worktree explanation")
    for name in source["other_tool_changes"]:
        require(Path(name).parent == Path("scripts/msm_batch") and name not in SOURCES,
                "build differences include product or evaluator")
    require(binary.name == stamp["binary"] and not binary.is_symlink()
            and digest(binary) == source["binary_sha256"] == stamp["binary_sha256"],
            "test binary differs from captured run")
    require(stamp["dataset_sha256"] == retrieval.FROZEN, "wrong dataset identity")
    hashes = source["shared_source_sha256"]
    require(hashes.keys() == SOURCES and hashes["scripts/msm_batch/retrieval.py"] == stamp["scorer_sha256"],
            "missing or unrecognized source identities")
    for name in SOURCES:
        require(digest(checkout / name) == hashes[name] == digest(ROOT / name),
                "source mismatch for " + name)
    return candidate


def replay(folder, stamp):
    fixture = read(folder / "cases.json")
    require(retrieval.digest(fixture) == retrieval.FROZEN, "fixture or labels changed")
    output = (folder / "capture.log").read_text(encoding="utf-8")
    require(f"test {retrieval.TEST} ... ok" in output and "1 passed; 0 failed; 0 ignored" in output,
            "Host benchmark incomplete")
    raw = [json.loads(line.removeprefix("MSM_ROW ")) for line in output.splitlines()
           if line.startswith("MSM_ROW ")]
    require(len(raw) == 232 and raw[-1]["unchanged"] is True, "invalid number of raw measurements")
    require(raw[0].keys() == {"cold_us", "index_bytes", "max_bytes", "max_notes",
                             "node_ids", "paths", "update_us"}, "invalid benchmark header")
    # init_space also creates the managed Home note in this frozen fixture.
    retained = 1 + sum(note["status"] != "forget" for note in fixture["notes"])
    require(raw[-1]["snapshotted"] == retained, "missing final Vault snapshot")
    rows = list(retrieval.score(fixture, raw))
    saved = [json.loads(s) for s in (folder / "results.jsonl").read_text().splitlines()]
    require(rows == saved and len({row["id"] for row in rows}) == 230,
            "sample results do not match replay")
    hard = {r["id"] for r in rows if r["category"] != "control"}
    require(hard == set(SUITES["retrieval"][1]), "missing hard retrieval cases")
    summary = retrieval.summarize(rows)
    summary.update({k: v for k, v in raw[0].items() if k not in ("paths", "node_ids")})
    if peak := re.search(r"(\d+)\s+maximum resident set size", output):
        summary["process_peak_rss_bytes"] = int(peak[1])
    summary.update(stamp, model_requests=0, extra_cost_usd=0)
    require(summary == read(folder / "summary.json"), "aggregate diverges from raw measurements")
    return summary, {r["id"]: (r, original) for r, original in zip(rows, raw[1:-1], strict=True)
                     if r["id"] in hard}


def checkpoint(source_dir, checkout, binary, destination):
    require(not destination.exists() and not destination.is_symlink(), "use a new checkpoint")
    destination.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        # Snapshot once. Include the shared files in the first case's raw
        # manifests and link every individual record to this same snapshot.
        root = Path(temp) / "checkpoint"
        raw = Path(temp) / "benchmark"
        raw.mkdir()
        for name in FILES:
            path = source_dir / name
            require(path.is_file() and not path.is_symlink(), "missing or linked source " + name)
            shutil.copyfile(path, raw / name)
        stamp = read(raw / "identity.json")
        candidate = verify_build(read(raw / "source.json"), stamp, checkout, binary)
        summary, data = replay(raw, stamp)
        journal = Journal(root, candidate)
        journal.directory.mkdir(parents=True)
        atomic(root / "candidate-registry.json", candidate)
        atomic(journal.directory / "candidate.json", candidate)
        cases = SUITES["retrieval"][1]
        shared = journal.directory / cases[0] / "benchmark"
        shared.parent.mkdir()
        raw.rename(shared)
        links = {str((shared / f).relative_to(journal.directory)): digest(shared / f) for f in FILES}
        for case in cases:
            row, measured = data[case]
            atomic(journal.directory / case / "capture.json", measured)
            result = dict(sample=row, aggregate=summary, source=links,
                          gate="verified measurement and aggregate thresholds; see sample.passed for individual outcome")
            journal.record(case, summary["passed"], json.dumps(result, ensure_ascii=False))
        journal.verify()
        if summary["passed"]:
            require(all(valid(journal.entries[k], root, candidate) for k in cases), "invalid shard")
        root.rename(destination)
        return summary["passed"]


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for arg in ("source", "checkout", "binary", "out"):
        cli.add_argument("--" + arg, type=Path, required=True)
    args = cli.parse_args()
    raise SystemExit(0 if checkpoint(args.source, args.checkout, args.binary, args.out) else 1)
