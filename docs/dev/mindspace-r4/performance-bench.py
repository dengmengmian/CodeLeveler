#!/usr/bin/env python3
"""R4 local performance/cost baseline (macOS, debug binary, isolated temp)."""
import binascii, json, os, shutil, statistics, struct, subprocess, sys, tempfile, time, zipfile, zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent.parent
BIN = ROOT / "target" / "debug" / "leveler"
FIX = Path(__file__).resolve().parent / "fixtures"
TMP = Path(tempfile.mkdtemp(prefix="r4-perf-", dir="/tmp"))
HOME = TMP / "home"; VAULT = TMP / "vault"; STATE = TMP / "state"; SRC = TMP / "src"
for d in (HOME, SRC): d.mkdir(parents=True)
ENV = dict(os.environ, LEVELER_HOME=str(HOME), NO_COLOR="1", LEVELER_LANG="en")

def run(args, timeout=180):
    t0 = time.perf_counter()
    p = subprocess.run(["/usr/bin/time", "-l", str(BIN), *args], env=ENV, capture_output=True, text=True, timeout=timeout)
    elapsed = time.perf_counter() - t0
    rss = None
    for line in p.stderr.splitlines():
        if "maximum resident set size" in line:
            parts = line.strip().split()
            if parts and parts[0].isdigit():
                rss = int(parts[0]) / (1024 * 1024)
    return {"elapsed_s": round(elapsed, 4), "rss_mb": round(rss, 2) if rss else None, "rc": p.returncode, "out": p.stdout, "err": p.stderr}

def cli_json(args):
    r = run(args)
    if r["rc"] != 0:
        raise RuntimeError(f"command failed {args}: rc={r['rc']}\n{r['err']}\n{r['out']}")
    return json.loads(r["out"]), r

def png_bytes(w, h):
    def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", binascii.crc32(t + d) & 0xffffffff)
    row = b"\x00" + bytes([20, 120, 200]) * w
    raw = row * h
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 1)) + chunk(b"IEND", b"")

def make_docx(path, paragraphs, table_rows):
    body = []
    for i in range(paragraphs):
        style = '<w:pPr><w:pStyle w:val="Heading1"/></w:pPr>' if i % 50 == 0 else ""
        body.append(f'<w:p>{style}<w:r><w:t>大规模文档段落 {i} LARGE_DOCX_TOKEN_{i} 内容填充文本。</w:t></w:r></w:p>')
    body.append("<w:tbl>")
    for r in range(table_rows):
        body.append(f"<w:tr><w:tc><w:p><w:r><w:t>表格行 {r}</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>TABLE_TOKEN_{r}</w:t></w:r></w:p></w:tc></w:tr>")
    body.append("</w:tbl>")
    doc = ('<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>'
           + "".join(body) + "<w:sectPr/></w:body></w:document>")
    ct = ('<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
          '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
          '<Default Extension="xml" ContentType="application/xml"/>'
          '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
    rels = ('<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", ct); z.writestr("_rels/.rels", rels); z.writestr("word/document.xml", doc)

def dir_size(path):
    total = 0; count = 0
    for root, _, files in os.walk(path):
        for name in files:
            p = os.path.join(root, name); total += os.path.getsize(p); count += 1
    return total, count

results = {"environment": {"binary": str(BIN), "platform": sys.platform, "profile": "debug (unoptimized)"}}
init = run(["mindspace", "init", "--vault", str(VAULT), "--state", str(STATE), "--name", "Perf", "--json"])
assert init["rc"] == 0, init["err"]
results["init"] = init

# Prepare large generated inputs.
multi_pages = []
for page in range(1, 21):
    multi_pages.append(f"第 {page} 页 MULTI_PAGE_TOKEN_{page} 部署验证记录内容\n")
multi_txt = "\f".join(multi_pages)
multi_src = SRC / "multi20.txt"; multi_src.write_text(multi_txt, encoding="utf-8")
multi_pdf = SRC / "multi20.pdf"
with multi_pdf.open("wb") as fh:
    subprocess.run(["cupsfilter", "-m", "application/pdf", str(multi_src)], stdout=fh, stderr=subprocess.DEVNULL, check=True)
large_docx = SRC / "large-plan.docx"; make_docx(large_docx, 600, 120)
large_txt = SRC / "large-cn.txt"
large_txt.write_text("".join(f"第{i}行 中文大型文本 LARGE_TXT_TOKEN_{i} 验收资料内容填充\n" for i in range(12000)), encoding="utf-8")
large_png = SRC / "large-image.png"; large_png.write_bytes(png_bytes(1600, 1200))

cases = [
    ("single_small_pdf", FIX / "manual-zh.pdf"),
    ("single_docx", FIX / "plan.docx"),
    ("single_txt", FIX / "notes-zh.txt"),
    ("single_image_png", FIX / "diagram.png"),
    ("single_image_jpg", FIX / "photo.jpg"),
    ("scanned_pdf", FIX / "scanned.pdf"),
    ("corrupt_pdf", FIX / "corrupt.pdf"),
    ("multi_page_pdf_20p", multi_pdf),
    ("large_docx_600p_120rows", large_docx),
    ("large_txt_12000lines", large_txt),
    ("large_image_1600x1200", large_png),
]
results["imports"] = {}
for name, path in cases:
    args = ["mindspace", "assets", "import", "--vault", str(VAULT), "--state", str(STATE), str(path), "--json"]
    r = run(args)
    out = json.loads(r["out"]) if r["out"].strip().startswith("{") else None
    asset = out["outcome"]["asset"] if out else None
    results["imports"][name] = {
        "elapsed_s": r["elapsed_s"], "rss_mb": r["rss_mb"], "rc": r["rc"],
        "parse_status": asset["parse_status"] if asset else None,
        "chunks": out["outcome"]["chunk_count"] if out else None,
        "index_synced": out["outcome"]["index_synced"] if out else None,
        "size_bytes": path.stat().st_size,
        "error": (asset or {}).get("parse_error") if asset else (r["err"].splitlines()[-1] if r["err"].splitlines() else None),
    }

# Dedup batch: five repeated imports of the same fixture.
first_hash = results["imports"]["single_small_pdf"]
vault_before, _ = dir_size(VAULT)
dedup = []
for _ in range(5):
    out, r = cli_json(["mindspace", "assets", "import", "--vault", str(VAULT), "--state", str(STATE), str(FIX / "manual-zh.pdf"), "--json"])
    dedup.append({"elapsed_s": r["elapsed_s"], "deduplicated": out["outcome"]["deduplicated"], "asset_id": out["outcome"]["asset"]["asset_id"]})
vault_after, _ = dir_size(VAULT)
results["dedup_batch_5"] = {"runs": dedup, "vault_bytes_before": vault_before, "vault_bytes_after": vault_after, "vault_bytes_added": vault_after - vault_before}

vault_assets_size, vault_assets_files = dir_size(VAULT / "04-Resources" / "Assets")
state_size, state_files = dir_size(STATE)
results["disk"] = {
    "vault_assets_bytes": vault_assets_size, "vault_asset_files": vault_assets_files,
    "state_bytes": state_size, "state_files": state_files,
    "source_total_bytes": sum(p.stat().st_size for _, p in cases),
}

# Asset list/status/verify timing.
status_out, status_run = cli_json(["mindspace", "assets", "status", "--vault", str(VAULT), "--state", str(STATE), "--json"])
list_out, list_run = cli_json(["mindspace", "assets", "list", "--vault", str(VAULT), "--state", str(STATE), "--json"])
verify_out, verify_run = cli_json(["mindspace", "assets", "verify", "--vault", str(VAULT), "--state", str(STATE), "--json"])
results["list_status_verify"] = {
    "status": {"elapsed_s": status_run["elapsed_s"], "counts": status_out},
    "list": {"elapsed_s": list_run["elapsed_s"], "total": list_out["total"]},
    "verify_all": {"elapsed_s": verify_run["elapsed_s"], "ok": verify_out["ok"], "assets": len(verify_out["assets"])},
}

# Search latency (process wall clock includes binary startup; status is the baseline).
queries = ["ALPHA_R4_PDF", "部署窗口", "GAMMA_R4_DOCX", "TABLE_TOKEN_119", "MULTI_PAGE_TOKEN_20", "LARGE_TXT_TOKEN_11000", "manual-zh.pdf", "does-not-exist-xyz"]
search = {}
for query in queries:
    samples = []
    hit_count = None
    for _ in range(3):
        out, r = cli_json(["mindspace", "assets", "search", "--vault", str(VAULT), "--state", str(STATE), query, "--json"])
        samples.append(r["elapsed_s"]); hit_count = len(out["results"])
    search[query] = {"median_s": round(statistics.median(samples), 4), "hits": hit_count}
results["search"] = search

# Delete and rebuild the derived index.
index_path = STATE / "index.sqlite"
index_size = index_path.stat().st_size if index_path.exists() else 0
index_path.unlink()
missing = run(["mindspace", "assets", "search", "--vault", str(VAULT), "--state", str(STATE), "ALPHA_R4_PDF", "--json"])
rebuild_out, rebuild_run = cli_json(["mindspace", "rebuild-index", "--vault", str(VAULT), "--state", str(STATE), "--json"])
after_rebuild, after_run = cli_json(["mindspace", "assets", "search", "--vault", str(VAULT), "--state", str(STATE), "ALPHA_R4_PDF", "--json"])
results["index_rebuild"] = {
    "index_bytes_before": index_size,
    "index_bytes_after": index_path.stat().st_size if index_path.exists() else 0,
    "search_without_index_rc": missing["rc"],
    "rebuild": {"elapsed_s": rebuild_run["elapsed_s"], "indexed_nodes": rebuild_out["indexed_nodes"]},
    "search_after_rebuild": {"elapsed_s": after_run["elapsed_s"], "hits": len(after_rebuild["results"])},
}

# Interrupted/cancel semantics are covered by crash-recovery tests; cancellation
# of an in-flight CLI import is not exposed as a command in this build.
results["cancellation"] = {"status": "NOT_EXPOSED", "note": "No cancel command in R4 CLI; interrupted copy is covered by staged/temp recovery tests."}
print(json.dumps(results, ensure_ascii=False, indent=2))
shutil.rmtree(TMP, ignore_errors=True)
