#!/usr/bin/env python3
"""Copy and verify the standalone Sales package without altering crate manifests."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess


GENERIC = (
    "leveler-agent-core", "leveler-context", "leveler-core", "leveler-engine-core",
    "leveler-lifecycle", "leveler-model", "leveler-protocol", "leveler-provider",
    "leveler-runtime-storage",
)
# Cargo resolves this inherited manifest reference before filtering dependency tests.
COPIED = (*GENERIC, "leveler-test-support")


def standalone(source, destination, platform, offline):
    root_manifest = (source / "Cargo.toml").read_text()
    inherited = root_manifest[root_manifest.index("[workspace.package]"):root_manifest.index("[profile.release]")]
    inherited = "\n".join(line for line in inherited.splitlines()
                          if not (line.startswith("leveler-") and line.split()[0] not in COPIED))
    members = ", ".join(f'"crates/{crate}"' for crate in COPIED)
    (destination / "Cargo.toml").write_text(f'[workspace]\nresolver = "3"\nmembers = [{members}]\n\n{inherited}\n')
    shutil.copy2(source / "rust-toolchain.toml", destination)
    for name in COPIED:
        shutil.copytree(source / "crates" / name, destination / "crates" / name,
                        ignore=shutil.ignore_patterns("target", "tests"))
    consumer = destination / "consumers/sales-agent"
    shutil.copytree(source / "consumers/sales-agent", consumer, ignore=shutil.ignore_patterns("target"))
    metadata = ["cargo", "+1.90.0", "metadata", "--locked", "--filter-platform", platform, "--format-version", "1"]
    if offline:
        metadata.append("--offline")
    resolved = json.loads(subprocess.check_output(metadata, cwd=consumer))
    packages = {package["id"]: package for package in resolved["packages"]}
    graph = {node["id"]: node for node in resolved["resolve"]["nodes"]}
    visited = set()
    queue = [resolved["resolve"]["root"]]
    while queue:
        identity = queue.pop()
        if identity not in visited:
            visited.add(identity)
            queue.extend(graph[identity]["dependencies"])
    local = {packages[identity]["name"]: graph[identity]["features"]
             for identity in visited if packages[identity]["source"] is None}
    assert set(local) == set(GENERIC) | {"sales-agent-consumer"}, local
    assert not any((destination / part).exists() for part in (
        ".git", ".leveler", "apps", "crates/leveler-storage", "crates/leveler-coding-grants",
        "crates/leveler-app", "crates/leveler-execution", "prompts",
    ))
    files = {str(path.relative_to(destination)): hashlib.sha256(path.read_bytes()).hexdigest()
             for path in sorted(destination.rglob("*")) if path.is_file()}
    for name, digest in files.items():
        if name != "Cargo.toml":
            assert digest == hashlib.sha256((source / name).read_bytes()).hexdigest(), name
    return {
        "source_head": subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip(),
        "rust_toolchain": "1.90.0", "platform": platform, "copies": files,
        "resolved_local_packages": local, "resolved_package_count": len(visited),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--platform", help="target triple; defaults to the pinned Rust host")
    parser.add_argument("--offline", action="store_true", help="resolve only cached registry dependencies")
    arguments = parser.parse_args()
    assert not any(arguments.destination.iterdir()), "provide a new empty directory"
    platform = arguments.platform
    if platform is None:
        rustc = subprocess.check_output(["rustc", "+1.90.0", "-vV"], text=True)
        platform = next(line.split(": ", 1)[1] for line in rustc.splitlines() if line.startswith("host: "))
    print(json.dumps(standalone(arguments.source.resolve(), arguments.destination.resolve(), platform, arguments.offline), indent=2, sort_keys=True))
