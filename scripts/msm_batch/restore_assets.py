#!/usr/bin/env python3
"""Restore missing synthetic files used by the existing R4/R4.1 parser tests.

Run python3 scripts/msm_batch/restore_assets.py before cargo test when the
ignored docs/dev tree is absent. Use --english-pdf to reuse a previous
cupsfilter output on a host without CUPS. Existing files are never replaced.
"""
import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "docs/design/mindspace-ui-v1-2/fixtures/sample-assets"
DEST = ROOT / "docs/dev/mindspace-r4/fixtures"
MANUAL = """Deployment manual

Document the maintenance window before the deployment.
DEPLOY_TOKEN_EN_P1
\fRollback manual

Confirm that the previous version is restored.
ROLLBACK_TOKEN_EN_P2
"""


def english_pdf(previous):
    if previous is not None:
        return previous.read_bytes()
    program = shutil.which("cupsfilter")
    if not program:
        raise SystemExit("Install CUPS or pass --english-pdf with a prior manual-en.pdf")
    with TemporaryDirectory() as tmp:
        source = Path(tmp) / "manual-en.txt"
        source.write_bytes(MANUAL.encode("ascii"))
        return subprocess.check_output(
            [program, "-i", "text/plain", "-m", "application/pdf", source],
            stderr=subprocess.PIPE, timeout=60,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, default=DEST)
    parser.add_argument("--english-pdf", type=Path)
    args = parser.parse_args()
    dest = args.destination.resolve()
    dest.mkdir(parents=True, exist_ok=True)
    # THIRD_PARTY_NOTICES.md identifies the Chinese sample as the original
    # R4 fixture. The prototype's PNG is also synthetic.
    files = {
        "manual-zh.pdf": (ASSETS / "Agent 系统设计手册.pdf").read_bytes,
        "diagram.png": (ASSETS / "knowledge-flow.png").read_bytes,
        "corrupt.pdf": lambda: b"%PDF-1.3\nintentionally truncated PDF\n",
        "manual-en.pdf": lambda: english_pdf(args.english_pdf),
    }
    for name, generate in files.items():
        file = dest / name
        if file.is_symlink():
            raise SystemExit(f"Refusing symlink {name}")
        if file.exists():
            print("kept", name, hashlib.sha256(file.read_bytes()).hexdigest())
            continue
        data = generate()
        if name.startswith("manual-") and not data.startswith(b"%PDF-"):
            raise SystemExit(f"Not a PDF: {name}")
        with file.open("xb") as output:
            output.write(data)
        print("created", name, hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    main()
