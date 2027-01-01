"""Shared, POSIX-only test process and evidence routines for the MSM suites."""
import contextlib
import csv
import hashlib
import json
import os
import signal
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "docs/dev/msm-gsa-v3.3-codex-batch-b"


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def atomic(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, mode="w", delete=False) as f:
        json.dump(data, f, ensure_ascii=False, indent=2, sort_keys=True)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(f.name, path)


def append(path, data):
    with path.open("a", encoding="utf-8") as f:
        f.write(json.dumps(data, ensure_ascii=False) + "\n")
        f.flush()
        os.fsync(f.fileno())


def run(cmd, *, cwd=ROOT, timeout=240, env=None, stdout=subprocess.PIPE):
    with subprocess.Popen(cmd, cwd=cwd, env=env, text=True, errors="replace",
                          stdout=stdout, stderr=subprocess.STDOUT, start_new_session=True) as child:
        try:
            output, _ = child.communicate(timeout=timeout)
        except BaseException:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            raise
    return child.returncode, output


def git(*args, cwd=ROOT):
    return subprocess.check_output(["git", *args], cwd=cwd).decode().strip()


def identity(root=ROOT):
    root = root.resolve(strict=True)
    if not (root/".git").exists():
        raise ValueError("expected a checkout root")
    revision = git("rev-parse", "HEAD", cwd=root)
    changes = subprocess.check_output(["git", "diff", "--binary", "HEAD"], cwd=root)
    extra = git("ls-files", "-z", "--others", "--exclude-standard", cwd=root)
    h = hashlib.sha256(changes)
    for name in filter(None, extra.split("\0")):
        path = root / name
        h.update(os.fsencode(name))
        h.update(os.fsencode(os.readlink(path)) if path.is_symlink() else digest(path).encode())
    return dict(commit=revision, tree=git("rev-parse", "HEAD^{tree}", cwd=root),
                worktree=h.hexdigest() if changes or extra else None, lock=digest(root / "Cargo.lock"))


def fence_fixture_git(base, env):
    """Keep Worker Git discovery inside a newly allocated disposable root."""
    root = base.resolve(strict=True)
    env["GIT_CEILING_DIRECTORIES"] = str(root)
    # Some child processes sanitize Git environment variables. A gitfile
    # pointing to a deliberately absent local path also stops upward search,
    # without making an empty fixture look like a Git checkout. An actual
    # repository created by a test below this boundary still takes priority.
    with (root / ".git").open("x", encoding="ascii") as boundary:
        boundary.write("gitdir: .msm-no-repository\n")


@contextlib.contextmanager
def isolated():
    """Only fresh directories in target. Avoid OS temp projects (capture disabled)."""
    parent = ROOT / "target/msm-batch/runs"
    parent.mkdir(parents=True, exist_ok=True)
    if parent.resolve() != parent:
        raise ValueError("run root contains a symlink")
    with tempfile.TemporaryDirectory(dir=parent) as folder:
        base = Path(folder)
        home = base / "msm/home"
        env = {"PATH": os.environ["PATH"], "LANG": "en_US.UTF-8", "RUST_MIN_STACK": "8388608",
               "LEVELER_DAEMON_IDLE_TIMEOUT_SECS": "5"}
        locations = {"HOME": home, "USERPROFILE": home, "LEVELER_HOME": home / ".leveler",
                     "TMPDIR": base / "tmp", "TEMP": base / "tmp", "TMP": base / "tmp",
                     "XDG_CONFIG_HOME": home / ".config", "XDG_CACHE_HOME": home / ".cache",
                     "XDG_STATE_HOME": home / ".local/state", "XDG_DATA_HOME": home / ".local/share",
                     "XDG_RUNTIME_DIR": base / "run", "LEVELER_MSM_RUN_DIR": base}
        for key, path in locations.items():
            path.mkdir(mode=0o700, parents=True, exist_ok=True)
            if not path.resolve().is_relative_to(base):
                raise ValueError("fixture path escaped")
            env[key] = str(path)
        (base / "workspace").mkdir()
        fence_fixture_git(base, env)
        yield base, env


def matrix():
    with (HERE / "deterministic.tsv").open(encoding="utf-8") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    expected = {f"{kind}-{i:03}" for kind, n in (("BASE",100),("EXT",60)) for i in range(1,n+1)}
    if {r["case"] for r in rows} != expected or len(rows) != len(expected):
        raise ValueError("missing or duplicated scenario")
    if len({(r["package"], r["target"], r["test"]) for r in rows}) != len(rows):
        raise ValueError("duplicate Rust test")
    return rows


def build_tests(rows, log, *, release=False):
    """Identify binaries through Cargo, never target directory globs."""
    artifacts = {}
    for package in sorted({r["package"] for r in rows}):
        targets = {r["target"] for r in rows if r["package"] == package}
        cmd = ["cargo", "test", "--locked", "--no-run", "-j", "4",
               "--message-format=json-render-diagnostics", "-p", package]
        if release:
            cmd.append("--release")
        for name in sorted(targets):
            cmd.extend(["--lib"] if name == "lib" else ["--test", name])
        print("Building", package, len(targets), "targets", flush=True)
        code, output = run(cmd, timeout=3600)
        with log.open("a") as f:
            for line in output.splitlines():
                if not line.startswith("{"):
                    print(line, file=f)
                    continue
                row = json.loads(line)
                if row["reason"] != "compiler-artifact" or not row.get("executable") or not row["profile"]["test"]:
                    continue
                target = row["target"]
                key = "lib" if "lib" in target["kind"] else target["name"]
                artifacts[package, key] = (Path(row["executable"]), Path(row["manifest_path"]).parent)
        if code:
            raise RuntimeError(f"cargo test --no-run failed for {package}, see {log}")
    return artifacts


def test_case(row, artifacts):
    binary, cwd = artifacts[row["package"], row["target"]]
    with isolated() as (_, env):
        code, listing = run([binary, "--list", row["test"]], cwd=cwd, env=env)
        names = [s.removesuffix(": test") for s in listing.splitlines()
                 if s.endswith(": test") and s.removesuffix(": test").split("::")[-1] == row["test"]]
        if code or len(names) != 1:
            return False, f"selection error for {row['test']}\n{listing}"
        code, output = run([binary, "--exact", names[0], "--test-threads=1", "--color=never"],
                           cwd=cwd, env=env, timeout=360)
        return (code == 0 and f"test {names[0]} ... ok" in output
                and "1 passed; 0 failed; 0 ignored" in output), output
