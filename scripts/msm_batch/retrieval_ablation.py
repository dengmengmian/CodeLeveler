"""Offline B14 diagnostic. Vary one input to a disposable SQLite FTS5 index.

This is not the application benchmark. All controls use the same approved
synthetic Markdown rows and compare excerpts under the Capture byte ceiling.
"""
import argparse
from collections import Counter
import json
import math
from pathlib import Path
import re
import sqlite3

from engine import atomic
from retrieval import FROZEN, allowed, digest, generate, score, summarize
from retrieval_hybrid import merge


def terms(text):
    # The frozen corpus contains Han characters and ASCII words and digits.
    return list(dict.fromkeys(token for word in re.findall(r"[a-z0-9]+|[\u4e00-\u9fff]+", text.lower())
                              for token in ([word] if word.isascii() or len(word) == 1 else
                                            [word[i:i + 2] for i in range(len(word) - 1)])))


def parts(text, unit):
    if unit == "note":
        yield text
    elif unit == "fact":
        yield from text.splitlines()
    else:
        # Paragraphs with the same 1600-byte line boundary as the host chunker.
        current = ""
        for line in text.splitlines():
            if current and (not line or len((current + "\n" + line).encode()) > 1600):
                yield current
                current = ""
            current = (current + "\n" + line).strip()
        if current:
            yield current


def replay(dataset, header, *, unit="fact", title_weight=1, aliases=True, with_context=True,
           rare=False, diversify=True):
    db = sqlite3.connect(":memory:")
    db.execute("CREATE VIRTUAL TABLE units USING fts5(title,body)")
    units = {}
    df = Counter()
    for note in dataset["notes"]:
        if note["status"] != "active":
            continue
        title = note["title"] + (" " + " ".join(note["aliases"]) if aliases else "")
        for block in parts(note["body"], unit):
            title_tokens, body = terms(title), terms(block)
            idx = db.execute("INSERT INTO units VALUES(?,?)", (" ".join(title_tokens), " ".join(body))).lastrowid
            vocab = set(title_tokens + body)
            df.update(vocab)
            units[idx] = (note, block, vocab)
    rows = [header]
    for case in dataset["cases"]:
        query = case["query"]
        if with_context:
            query = case["context"] + " " + query
        tokens = terms(query)[:48]
        expr = " OR ".join(f'"{t}"' for t in tokens)
        ranked = []
        for idx, bm25 in db.execute(
                "SELECT rowid,bm25(units,?,1) FROM units WHERE units MATCH ?", (title_weight, expr)):
            note, block, vocab = units[idx]
            if not allowed(note, case, True):
                continue
            weight = sum(math.log((len(units) + 1) / (df[t] + 1)) ** 2 for t in tokens if t in vocab)
            ranked.append((-weight if rare else bm25, note["key"], idx, block))
        seen, selected = set(), []
        for _, key, _, block in sorted(ranked):
            if diversify and key in seen:
                continue
            selected.extend((key, line) for line in block.splitlines()[:12])
            seen.add(key)
            if len(seen) == header["max_notes"]:
                break
        rendered = merge("", selected, header["paths"], header["max_bytes"], header["max_notes"],
                         header.get("node_ids"))
        rows.append(dict(id=case["id"], rendered=rendered, brief="", elapsed_us=0, recall_us=0, tokens=0))
    rows.append({"unchanged": True})
    db.close()
    return list(score(dataset, rows))


def main(base, out):
    dataset = generate()
    if digest(dataset) != FROZEN or digest(json.loads((base / "cases.json").read_text())) != FROZEN:
        raise ValueError("unexpected dataset")
    out.mkdir(parents=True, exist_ok=False)
    with (base / "capture.log").open() as f:
        header = next(json.loads(line.removeprefix("MSM_ROW ")) for line in f if line.startswith("MSM_ROW "))
    variants = {
        "note": {"unit": "note"}, "paragraph": {"unit": "paragraph"}, "fact": {},
        "emphasize_title": {"title_weight": 4}, "no_aliases": {"aliases": False},
        "rare_idf_squared": {"rare": True}, "no_context": {"with_context": False},
        "multiple_rows_per_note": {"diversify": False},
    }
    report = {"dataset_sha256": FROZEN, "sqlite": sqlite3.sqlite_version, "variants": {}}
    for name, options in variants.items():
        results = replay(dataset, header, **options)
        summary = summarize(results)
        report["variants"][name] = {k: summary[k] for k in ("all", "answerable_recall", "category", "classification")}
        with (out / f"{name}.jsonl").open("w") as f:
            for row in results:
                f.write(json.dumps({k: row[k] for k in ("id", "candidates", "rank", "precision_at_5")}) + "\n")
        print(name, summary["classification"]["ANSWERABLE"]["hits"], summary["category"]["long_note"]["hits"])
    atomic(out / "summary.json", report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    main(args.base, args.out)
