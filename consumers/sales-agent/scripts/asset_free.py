#!/usr/bin/env python3
"""Copy and verify an independent consumer without altering crate manifests."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess


SALES_RUNTIME = (
    "leveler-agent-core", "leveler-context", "leveler-core", "leveler-engine-core",
    "leveler-lifecycle", "leveler-model", "leveler-protocol", "leveler-provider",
    "leveler-runtime-storage",
)
CONSUMERS = {
    "sales-agent": SALES_RUNTIME,
    "generic-lifecycle": ("leveler-lifecycle",),
}


def standalone(source, destination, platform, offline, consumer_name):
    runtime = CONSUMERS[consumer_name]
    copied = {crate: Path("runtime/crates") / crate for crate in runtime}
    if consumer_name == "sales-agent":
        # Cargo resolves this inherited reference before filtering dependency tests.
        copied["leveler-test-support"] = Path("tools/leveler-test-support")
    root_manifest = (source / "Cargo.toml").read_text()
    inherited = root_manifest[root_manifest.index("[workspace.package]"):root_manifest.index("[profile.release]")]
    inherited = "\n".join(line for line in inherited.splitlines()
                          if not (line.startswith("leveler-") and line.split()[0] not in copied))
    members = ", ".join(f'"{path.as_posix()}"' for path in copied.values())
    (destination / "Cargo.toml").write_text(f'[workspace]\nresolver = "3"\nmembers = [{members}]\n\n{inherited}\n')
    shutil.copy2(source / "rust-toolchain.toml", destination)
    for path in copied.values():
        shutil.copytree(source / path, destination / path,
                        ignore=shutil.ignore_patterns("target", "tests"))
    consumer_path = Path("consumers") / consumer_name
    consumer = destination / consumer_path
    shutil.copytree(source / consumer_path, consumer, ignore=shutil.ignore_patterns("target"))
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
    assert set(local) == set(runtime) | {f"{consumer_name}-consumer"}, local
    runtime_versions = {}
    for identity in visited:
        package = packages[identity]
        if package["name"] in runtime and package["source"] is None:
            manifest = destination / copied[package["name"]] / "Cargo.toml"
            assert Path(package["manifest_path"]).resolve() == manifest, package["name"]
            runtime_versions[package["name"]] = package["version"]
    assert not any((destination / part).exists() for part in (
        ".git", ".leveler", "apps", "capabilities", "crates", "domains", "products", "prompts",
    ))
    files = {str(path.relative_to(destination)): hashlib.sha256(path.read_bytes()).hexdigest()
             for path in sorted(destination.rglob("*")) if path.is_file()}
    for relative, digest in files.items():
        if relative != "Cargo.toml":
            assert digest == hashlib.sha256((source / relative).read_bytes()).hexdigest(), relative
    return {
        "source_head": subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip(),
        "consumer": consumer_name, "rust_toolchain": "1.90.0", "resolved_runtime_versions": runtime_versions,
        "platform": platform, "copies": files,
        "resolved_local_packages": local, "resolved_package_count": len(visited),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--consumer", choices=CONSUMERS, default="sales-agent")
    parser.add_argument("--platform", help="target triple; defaults to the pinned Rust host")
    parser.add_argument("--offline", action="store_true", help="resolve only cached registry dependencies")
    arguments = parser.parse_args()
    assert not any(arguments.destination.iterdir()), "provide a new empty directory"
    platform = arguments.platform
    if platform is None:
        rustc = subprocess.check_output(["rustc", "+1.90.0", "-vV"], text=True)
        platform = next(line.split(": ", 1)[1] for line in rustc.splitlines() if line.startswith("host: "))
    proof = standalone(arguments.source.resolve(), arguments.destination.resolve(), platform, arguments.offline, arguments.consumer)
    print(json.dumps(proof, indent=2, sort_keys=True))
