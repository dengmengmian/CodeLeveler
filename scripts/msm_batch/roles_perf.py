"""Pair Bot workloads on the exact leveler-app release libraries of two CLIs.

The baseline predates the integration tests. Compile the same external test
driver on each side, without modifying the baseline package or rebuilding it
with a different dependency/feature graph. Require the original Cargo output.
"""
import filecmp
import json
from functools import lru_cache
from pathlib import Path
import re
import subprocess
import tempfile
import time

from engine import ROOT, atomic, digest, run
from gateway import recorded
from live import selected_revision, tally

CASES = {
    "PERF-17": "role_27_bot_private",
    "PERF-18": "role_30_group_members",
    "PERF-19": "role_31_worker",
    "PERF-21": "role_44_automation",
}
TESTS = ROOT / "products/codeleveler/leveler-app/tests"
DRIVER = TESTS / "msm_roles_real.rs"
SUPPORT = TESTS / "support/msm_real.rs"
MEMORY = TESTS / "mindspace_real_provider.rs"
EXTRA = TESTS / "msm_real_provider.rs"
COHORT = TESTS / "support/msm_cohort.rs"
GIT = ROOT / "tools/leveler-test-support/src/git.rs"
SOURCES = [DRIVER, SUPPORT, MEMORY, EXTRA, COHORT, GIT, Path(__file__)]


def release_libraries(binary):
    """Resolve by CLI content, then by recorded Cargo dependency fingerprints."""
    deps = binary.parent / "deps"
    fingerprints = binary.parent / ".fingerprint"
    cli = []
    for candidate in fingerprints.glob("leveler-cli-*/bin-leveler.json"):
        linked = deps / ("leveler-" + candidate.parent.name.rsplit("-", 1)[1])
        if linked.is_file() and filecmp.cmp(linked, binary, shallow=False):
            cli.append(candidate)
    if len(cli) != 1:
        raise RuntimeError("expected one exact release CLI in the original Cargo target")
    by_hash = {}
    for path in fingerprints.glob("*/lib-*"):
        if not path.name.endswith(".json"):
            by_hash.setdefault(path.read_text().strip(), []).append(path)

    def locate(manifest, name):
        key, = (h for _, crate, _, h in json.loads(manifest.read_text())["deps"] if crate == name)
        source, = by_hash[key.to_bytes(8, "little").hex()]
        suffix = source.parent.name.rsplit("-", 1)[1]
        path = deps / f"lib{source.name[4:]}-{suffix}.rlib"
        if not path.is_file() or path.stat().st_mtime_ns > binary.stat().st_mtime_ns:
            raise RuntimeError(f"missing or newer release dependency {name}")
        return path, source.with_suffix(".json")

    app, manifest = locate(cli[0], "leveler_app")
    libraries = {"leveler_app": app}
    for name in ("leveler_agent", "leveler_client_protocol", "leveler_execution",
                 "leveler_project", "leveler_mindspace", "leveler_storage", "leveler_model",
                 "leveler_core", "tokio", "toml", "serde_json"):
        libraries[name] = locate(manifest, name)[0]
    return libraries


@lru_cache(maxsize=4)
def _link(binary, cli_hash, hashes):
    """Compile the same test driver once for all memory and role comparisons."""
    libraries = release_libraries(binary)
    code, compiler = run(["rustc", "--version"])
    if code:
        raise RuntimeError("release test compiler is unavailable")
    files = [*SOURCES, *libraries.values()]
    before = {f.name: digest(f) for f in files}
    if tuple(before[f.name] for f in SOURCES) != hashes:
        raise RuntimeError("role source changed before compilation")
    target = ROOT / "target/msm-batch/roles"
    target.mkdir(parents=True, exist_ok=True)
    for entry in target.glob(cli_hash[:12] + "-*/build.json"):
        if entry.is_symlink() or entry.parent.is_symlink():
            continue
        manifest = json.loads(entry.read_text())
        artifact = entry.parent / "msm_roles_real"
        if (manifest["cli"] == str(binary) and manifest["cli_sha256"] == cli_hash
                and manifest["inputs"] == before and manifest["compiler"] == compiler.strip()
                and artifact.is_file() and not artifact.is_symlink()
                and digest(artifact) == manifest["role_sha256"]):
            return artifact
    folder = Path(tempfile.mkdtemp(prefix=cli_hash[:12] + "-", dir=target))
    artifact = folder / "msm_roles_real"
    # Keep cohort::* and the original memory test paths intact. Namespace
    # the other integration targets to avoid clashing fixture implementations.
    driver = folder / "journeys.rs"
    (folder / "support").mkdir()
    for file in (COHORT, SUPPORT):
        (folder / "support" / file.name).write_bytes(file.read_bytes())
    driver.write_text(MEMORY.read_text() + "\n" +
                      f"#[path={json.dumps(str(DRIVER))}] mod roles;\n" +
                      f"#[path={json.dumps(str(EXTRA))}] mod extra;\n")
    fixture = folder / "support.rs"
    fixture.write_text(f"#[path={json.dumps(str(GIT))}] pub mod git;\n")
    helper = folder / "libleveler_test_support.rlib"
    # Product code comes from release bitcode; never combine other product
    # versions, change features or copy test sources into the baseline.
    flags = ["--edition", "2024", "-C", "opt-level=1", "-C", "codegen-units=4", "-C", "debuginfo=0"]
    commands = [["rustc", *flags, "--crate-name", "leveler_test_support", "--crate-type",
                 "rlib", fixture, "-o", helper]]
    cmd = ["rustc", *flags, "--test", "-L", f"dependency={binary.parent / 'deps'}",
           "-C", "lto=thin", "--extern", f"leveler_test_support={helper}"]
    for path in (binary.parent / "build").glob("platform-macos-*/output"):
        for line in path.read_text().splitlines():
            if line.startswith("cargo:rustc-link-search=native=") and "/swift" in line:
                cmd.extend(["-L", line.split("=", 1)[1]])
    if any("/swift" in arg for arg in cmd):
        cmd.extend(["-C", "link-arg=-Wl,-rpath,/usr/lib/swift"])
    for name, lib in libraries.items():
        cmd.extend(["--extern", f"{name}={lib}"])
    commands.append([*cmd, driver, "-o", artifact])
    commands.append([artifact, "--list"])
    with (folder / "build.log").open("w") as f:
        for command in commands:
            code, output = run(command, timeout=2400)
            print(output.replace(str(ROOT), "[repo]"), file=f)
            if code:
                raise RuntimeError(f"cannot link role tests, see {folder / 'build.log'}")
    expected = [f"roles::{name}" for name in CASES.values()]
    expected.extend(["cohort::sample", "cohort::cancel_dream", "cohort::compact_memory"])
    if any(f"{name}: test" not in output for name in expected):
        raise RuntimeError("role journeys missing from the linked executable")
    if before != {f.name: digest(f) for f in files} or cli_hash != digest(binary):
        raise RuntimeError("role comparison inputs changed during build")
    manifest = dict(cli=str(binary), cli_sha256=cli_hash, inputs=before, flags=flags + ["-C", "lto=thin"],
                    compiler=compiler.strip(), role_sha256=digest(artifact))
    atomic(folder / "build.json", manifest)
    return artifact


def build(binary, out_dir):
    """Produce a test-only consumer under target, a hashed manifest in out_dir."""
    binary = Path(binary).resolve(strict=True)
    cli_hash = digest(binary)
    artifact = _link(binary, cli_hash, tuple(digest(f) for f in SOURCES))
    manifest = json.loads((artifact.parent / "build.json").read_text())
    if digest(artifact) != manifest["role_sha256"]:
        raise RuntimeError("release journey executable changed")
    out_dir = Path(out_dir)
    atomic(out_dir / f"roles-{cli_hash[:12]}.json", {**manifest, "cli": binary.name})
    (out_dir / f"roles-{cli_hash[:12]}.log").write_bytes((artifact.parent / "build.log").read_bytes())
    return artifact


def build_memory(binary, out_dir):
    return build(binary, out_dir)


def execute(directory, config, role_binary, candidate, case, seed):
    """Run exactly one role in the normal paired ledger and isolation policy."""
    if not re.fullmatch(r"[a-fA-F0-9]{8}", seed):
        raise ValueError("role pair requires eight hex digits")
    name = "roles::" + CASES[case]
    role_binary = Path(role_binary)
    manifest = json.loads((role_binary.parent / "build.json").read_text())
    binary = Path(manifest["cli"])
    if digest(binary) != manifest["cli_sha256"] or digest(role_binary) != manifest["role_sha256"]:
        raise RuntimeError("role comparison artifact changed")
    selected_revision(binary, candidate["commit"])
    started = time.monotonic()
    with recorded(directory, config, role_binary, candidate, "comparison", case, 24) as (
            base, env, proxy):
        env["LEVELER_MSM_ROLE_SEED"] = seed
        atomic(directory / "input.json", dict(test=name, seed=seed, cli_sha256=manifest["cli_sha256"]))
        try:
            code, output = run([role_binary, "--ignored", "--exact", name, "--nocapture"],
                               cwd=base / "workspace", env=env, timeout=1200)
        except subprocess.TimeoutExpired:
            code, output = 124, "role process timed out"
        output = output.replace(proxy.token, "[local]").replace(proxy.secret, "[redacted]")
        (directory / "result.log").write_text(output.replace(str(base), "[run]"))
        calls = {}
        for line in proxy.wire.read_text().splitlines():
            for message in json.loads(line).get("messages", []):
                for call in message.get("tool_calls") or []:
                    if call.get("id"):
                        calls[call["id"]] = call.get("function", {}).get("name")
    product = json.loads((directory / "product.json").read_text())
    passed = code == 0 and "1 passed; 0 failed" in output and bool(proxy.events)
    result = dict(passed=passed, code=code, test=name, tools=list(calls.values()),
                  kinds=[r["kind"] for r in product], ttft_ms=[r["ttft_ms"] for r in product],
                  elapsed_ms=round((time.monotonic()-started)*1000), **tally(proxy.events))
    atomic(directory / "journey.json", result)
    return result
