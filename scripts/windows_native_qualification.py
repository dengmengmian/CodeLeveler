#!/usr/bin/env python3
"""Windows Native Qualification v1 scenario runner (W19/W20).

Runs real product scenarios against a Windows-native `leveler.exe` build in
isolated homes/workspaces (process-level environment; no user profile or
registry writes). Each scenario records its own evidence, command, exit code
and status. The runner is resumable: completed PASS results are reused unless
`--force` or `--rerun-failed` asks for another pass.

Usage (from the qualification worktree):
    python scripts/windows_native_qualification.py list
    python scripts/windows_native_qualification.py state
    python scripts/windows_native_qualification.py run --binary <leveler.exe>
    python scripts/windows_native_qualification.py run --stage A --binary <leveler.exe>
    python scripts/windows_native_qualification.py run --scenario A01 --binary <leveler.exe>
    python scripts/windows_native_qualification.py run --rerun-failed --binary <leveler.exe>
    python scripts/windows_native_qualification.py verify-evidence
"""
from __future__ import annotations

import argparse
import base64
import ctypes
import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Callable, Optional

ROOT = Path(__file__).resolve().parent.parent
STATE_DIR = ROOT / "docs" / "dev" / "windows-native-qualification-v1"
EVIDENCE_DIR = STATE_DIR / "evidence"
SCENARIO_DIR = EVIDENCE_DIR / "qualification"
RESULTS_FILE = SCENARIO_DIR / "scenario-results.json"
RUNNER_LOG = SCENARIO_DIR / "runner.log"

PASS = "PASS"
FAIL = "FAIL"
NOT_RUN = "NOT_RUN"
BLOCKED_ENVIRONMENT = "BLOCKED_ENVIRONMENT"
EXTERNAL_TOOLCHAIN_UNAVAILABLE = "EXTERNAL_TOOLCHAIN_UNAVAILABLE"

# The 200 independent scenarios from the qualification contract.
SCENARIO_GROUPS: dict[str, list[tuple[str, str]]] = {
    "A": [
        ("A01", "CLI 原生启动"), ("A02", "TUI 原生启动"), ("A03", "Desktop 原生启动"),
        ("A04", "Runtime 原生启动"), ("A05", "Server 原生启动"), ("A06", "无项目启动"),
        ("A07", "中文项目启动"), ("A08", "空格路径启动"), ("A09", "非管理员启动"),
        ("A10", "重启恢复"),
    ],
    "B": [
        ("B01", "盘符绝对路径"), ("B02", "相对路径"), ("B03", "混合分隔符"),
        ("B04", "中文路径"), ("B05", "Emoji 路径"), ("B06", "长路径"),
        ("B07", "大小写别名"), ("B08", "UNC 路径"), ("B09", "特殊字符路径"),
        ("B10", "不存在或不可达路径"),
    ],
    "C": [
        ("C01", "创建文件"), ("C02", "读取文件"), ("C03", "编辑文件"),
        ("C04", "原子替换"), ("C05", "删除文件"), ("C06", "移动文件"),
        ("C07", "文件锁"), ("C08", "只读文件"), ("C09", "同名冲突"),
        ("C10", "并发编辑保护"),
    ],
    "D": [
        ("D01", "UTF-8"), ("D02", "UTF-8 BOM"), ("D03", "CRLF"), ("D04", "LF"),
        ("D05", "混合换行"), ("D06", "UTF-16LE 处理"), ("D07", "中文输出"),
        ("D08", "Emoji 输出"), ("D09", "非法字节"), ("D10", "编辑后编码保持"),
    ],
    "E": [
        ("E01", "PowerShell"), ("E02", "Windows PowerShell"), ("E03", "cmd"),
        ("E04", "原生 exe"), ("E05", "cmd 包装命令"), ("E06", "空格参数"),
        ("E07", "引号参数"), ("E08", "管道"), ("E09", "重定向"), ("E10", "命令不存在"),
    ],
    "F": [
        ("F01", "正常退出"), ("F02", "非零退出"), ("F03", "超时"), ("F04", "Ctrl+C"),
        ("F05", "主动取消"), ("F06", "父子进程"), ("F07", "多层进程"),
        ("F08", "大输出"), ("F09", "管道关闭"), ("F10", "进程资源回收"),
    ],
    "G": [
        ("G01", "ConPTY 建立"), ("G02", "基础交互"), ("G03", "中文输入"),
        ("G04", "ANSI 输出"), ("G05", "Resize"), ("G06", "快捷键"),
        ("G07", "Python REPL"), ("G08", "Node REPL"), ("G09", "多终端隔离"),
        ("G10", "关闭后资源回收"),
    ],
    "H": [
        ("H01", "单 Host"), ("H02", "多 Host"), ("H03", "无项目 Host"),
        ("H04", "多客户端"), ("H05", "IPC 身份验证"), ("H06", "断线"),
        ("H07", "重连"), ("H08", "重复启动"), ("H09", "旧端点恢复"),
        ("H10", "Runtime 异常退出"),
    ],
    "I": [
        ("I01", "Request Approval"), ("I02", "Auto"), ("I03", "Full Access"),
        ("I04", "审批同意"), ("I05", "审批拒绝"), ("I06", "审批失效"),
        ("I07", "跨项目访问保护"), ("I08", "Junction 目录边界"), ("I09", "Symlink 目录边界"),
        ("I10", "Read-only Worker"),
    ],
    "J": [
        ("J01", "Git 初始化"), ("J02", "Git Status"), ("J03", "Git Diff"),
        ("J04", "Git Commit"), ("J05", "Git 工作树"), ("J06", "工作树并发"),
        ("J07", "中文文件"), ("J08", "大小写重命名"), ("J09", "CRLF 差异"),
        ("J10", "工作树清理"),
    ],
    "K": [
        ("K01", "Rust Cargo"), ("K02", "Node.js"), ("K03", "npm"), ("K04", "Python"),
        ("K05", "Python 虚拟环境"), ("K06", "搜索"), ("K07", "文件编辑工具"),
        ("K08", "命令工具"), ("K09", "测试验证工具"), ("K10", "真实文件交付"),
    ],
    "L": [
        ("L01", "Skill 发现"), ("L02", "Skill 加载"), ("L03", "Skill 资源路径"),
        ("L04", "Skill 中文路径"), ("L05", "MCP Node"), ("L06", "MCP Python"),
        ("L07", "MCP HTTP"), ("L08", "MCP 断开恢复"), ("L09", "MCP 工具调用"),
        ("L10", "MCP 进程回收"),
    ],
    "M": [
        ("M01", "Windows 窗口"), ("M02", "原生菜单"), ("M03", "快捷键"),
        ("M04", "文件选择"), ("M05", "文件拖放"), ("M06", "文件打开"),
        ("M07", "Explorer"), ("M08", "多窗口"), ("M09", "高 DPI"), ("M10", "关闭恢复"),
    ],
    "N": [
        ("N01", "TUI 80×24"), ("N02", "TUI 160×48"), ("N03", "TUI 中文"),
        ("N04", "TUI 交互"), ("N05", "CLI JSONL"), ("N06", "CLI Resume"),
        ("N07", "CLI 取消"), ("N08", "Server Session"), ("N09", "Server 事件"),
        ("N10", "Server 关闭"),
    ],
    "O": [
        ("O01", "创建 Bot"), ("O02", "无项目 Bot"), ("O03", "默认模型"),
        ("O04", "Bot 私聊"), ("O05", "多项目 Bot"), ("O06", "默认项目修改"),
        ("O07", "Bot 权限"), ("O08", "Bot 暂停恢复"), ("O09", "Bot 历史"),
        ("O10", "Bot 重启恢复"),
    ],
    "P": [
        ("P01", "Group 创建"), ("P02", "GroupConversation"), ("P03", "多项目群聊"),
        ("P04", "Worker 创建"), ("P05", "Worker 并发"), ("P06", "Worker 取消"),
        ("P07", "Worker 重试"), ("P08", "Worker 验证"), ("P09", "Worker 交付"),
        ("P10", "False Completion 负控"),
    ],
    "Q": [
        ("Q01", "Schedule"), ("Q02", "Event"), ("Q03", "Projectless"),
        ("Q04", "Grant"), ("Q05", "暂停"), ("Q06", "恢复"), ("Q07", "Retry"),
        ("Q08", "Cancel"), ("Q09", "Budget"), ("Q10", "Worker 唤醒与恢复"),
    ],
    "R": [
        ("R01", "Markdown 创建"), ("R02", "Unicode Vault"), ("R03", "Remember"),
        ("R04", "Correct"), ("R05", "Forget"), ("R06", "Recall"),
        ("R07", "外部编辑"), ("R08", "外部删除与移动"), ("R09", "Reindex"),
        ("R10", "SQLite 恢复"),
    ],
    "S": [
        ("S01", "Browser 启动"), ("S02", "Browser 导航"), ("S03", "Browser 点击与输入"),
        ("S04", "Browser 截图"), ("S05", "Browser 文件交互"), ("S06", "Computer Use 截图"),
        ("S07", "Computer Use 坐标"), ("S08", "合成窗口点击"), ("S09", "Native Actions"),
        ("S10", "原生能力不可用负控"),
    ],
    "T": [
        ("T01", "原生 Release 构建"), ("T02", "Desktop 打包"), ("T03", "隔离便携启动"),
        ("T04", "路径含空格安装目录"), ("T05", "中文资源目录"), ("T06", "Runtime 随包发现"),
        ("T07", "隔离安装"), ("T08", "升级数据保留"), ("T09", "隔离卸载"),
        ("T10", "正常退出与资源回收"),
    ],
}

ALL_SCENARIOS: list[tuple[str, str]] = [
    item for group in SCENARIO_GROUPS.values() for item in group
]
READY_STATUSES = {PASS, FAIL, NOT_RUN, BLOCKED_ENVIRONMENT, EXTERNAL_TOOLCHAIN_UNAVAILABLE}


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load_results() -> dict:
    if RESULTS_FILE.is_file():
        try:
            data = json.loads(RESULTS_FILE.read_text(encoding="utf-8"))
            if isinstance(data, dict) and isinstance(data.get("scenarios"), dict):
                return data
        except (OSError, ValueError):
            pass
    return {"schema": "windows-native-qualification-scenarios/v1", "updated_at": None, "scenarios": {}}


def save_results(data: dict) -> None:
    SCENARIO_DIR.mkdir(parents=True, exist_ok=True)
    data["updated_at"] = utc_now()
    tmp = RESULTS_FILE.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(RESULTS_FILE)


@dataclass
class ScenarioResult:
    scenario: str
    status: str
    detail: str
    evidence: list[str] = field(default_factory=list)
    command: str = ""
    exit_code: Optional[int] = None
    duration_ms: int = 0


class Context:
    def __init__(self, binary: Path, work_root: Path, evidence_root: Path):
        self.binary = binary
        self.work_root = work_root
        self.evidence_root = evidence_root
        self.counter = 0
        self._mock: Optional[MockProvider] = None

    def new_dir(self, label: str) -> Path:
        self.counter += 1
        safe = "".join(ch if ch.isalnum() or ch in "-_" else "_" for ch in label)[:40]
        path = self.work_root / f"{self.counter:03d}-{safe}"
        path.mkdir(parents=True, exist_ok=False)
        return path

    def evidence_file(self, scenario: str, name: str) -> Path:
        directory = self.evidence_root / scenario
        directory.mkdir(parents=True, exist_ok=True)
        return directory / name

    def isolated_env(self, base: Path, extra: Optional[dict[str, str]] = None) -> dict[str, str]:
        env = dict(os.environ)
        # Product child commands must build in their own isolated workspace,
        # not inherit a developer/qualification shared cargo target cache.
        env.pop("CARGO_TARGET_DIR", None)
        home = base / "home"
        temp = base / "temp"
        appdata = home / "AppData" / "Roaming"
        local = home / "AppData" / "Local"
        for directory in (home, temp, appdata, local):
            directory.mkdir(parents=True, exist_ok=True)
        env.update(
            LEVELER_HOME=str(home),
            HOME=str(home),
            USERPROFILE=str(home),
            APPDATA=str(appdata),
            LOCALAPPDATA=str(local),
            TEMP=str(temp),
            TMP=str(temp),
        )
        # Keep the installed Rust toolchain discoverable while the user
        # profile/home stay isolated for the product under test.
        host_home = Path(os.path.expanduser("~"))
        if not env.get("RUSTUP_HOME") and (host_home / ".rustup").is_dir():
            env["RUSTUP_HOME"] = str(host_home / ".rustup")
        if not env.get("CARGO_HOME") and (host_home / ".cargo").is_dir():
            env["CARGO_HOME"] = str(host_home / ".cargo")
        # Keep the host-provided secrets out of qualification children even
        # when a scenario throws: no real provider credential is needed.
        for key in list(env):
            upper = key.upper()
            if upper.endswith(("_API_KEY", "_TOKEN", "_SECRET", "_PASSWORD")):
                if upper not in {
                    "LEVELER_DAEMON_TOKEN", "LEVELER_SERVER_TOKEN_FILE",
                } and not upper.startswith("LEVELER_TEST_"):
                    env.pop(key, None)
        if extra:
            env.update(extra)
        return env

    def write_config(self, config_dir: Path, mock_url: str) -> None:
        providers = config_dir / "providers"
        models = config_dir / "models"
        providers.mkdir(parents=True, exist_ok=True)
        models.mkdir(parents=True, exist_ok=True)
        (providers / "mock.yaml").write_text(
            f"id: mock\nprotocol: openai_chat\nbase_url: {mock_url}\n", encoding="utf-8"
        )
        (models / "m.yaml").write_text(
            """id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
""",
            encoding="utf-8",
        )

    def run(
        self,
        args: list[str],
        *,
        cwd: Path,
        env: dict[str, str],
        timeout: float = 60,
        stdin: Optional[bytes] = None,
        evidence_path: Optional[Path] = None,
    ) -> tuple[int, str, str]:
        command = [str(self.binary), *args]
        try:
            completed = subprocess.run(
                command,
                cwd=str(cwd),
                env=env,
                input=stdin,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=timeout,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
            code, out, err = completed.returncode, completed.stdout, completed.stderr
        except subprocess.TimeoutExpired as error:
            code = 124
            out = error.stdout or b""
            err = (error.stderr or b"") + b"\n[runner] timeout\n"
        except OSError as error:
            code, out, err = 127, b"", f"[runner] spawn failed: {error}\n".encode()
        out_text = out.decode("utf-8", errors="replace")
        err_text = err.decode("utf-8", errors="replace")
        if evidence_path is not None:
            evidence_path.write_text(
                "$ " + " ".join(command) + "\n"
                + f"cwd: {cwd}\n"
                + f"exit_code: {code}\n"
                + "--- stdout ---\n" + out_text
                + "\n--- stderr ---\n" + err_text,
                encoding="utf-8",
            )
        return code, out_text, err_text


class MockProvider:
    """Scriptable local OpenAI-compatible SSE provider for real product runs."""

    def __init__(self):
        self.requests: list[dict] = []
        self.script: Callable[[dict, "MockProvider"], list[dict]] = self.default_script
        self._server = None
        self._thread = None
        self.url = ""

    @staticmethod
    def default_script(request: dict, _provider: "MockProvider") -> list[dict]:
        return [{"role": "assistant", "content": "ok"}]

    def start(self) -> "MockProvider":
        provider = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format, *args):  # noqa: A002
                return

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0") or "0")
                body = self.rfile.read(length)
                try:
                    parsed = json.loads(body.decode("utf-8", errors="replace"))
                except ValueError:
                    parsed = {"raw": body.decode("utf-8", errors="replace")}
                provider.requests.append(parsed)
                try:
                    frames = provider.script(parsed, provider)
                except Exception as error:  # runner diagnostics, not product
                    frames = [{"role": "assistant", "content": f"mock-script-error: {error}"}]
                payload = bytearray()
                for frame in frames:
                    if frame.get("_raw"):
                        payload.extend(frame["_raw"].encode("utf-8"))
                        continue
                    if frame.get("role") == "assistant" and "tool_calls" in frame:
                        delta = {
                            "tool_calls": [
                                {
                                    "index": index,
                                    "id": call.get("id", f"call-{len(provider.requests)}-{index}"),
                                    "type": "function",
                                    "function": {
                                        "name": call["name"],
                                        "arguments": json.dumps(
                                            call.get("arguments", {}), ensure_ascii=False
                                        ),
                                    },
                                }
                                for index, call in enumerate(frame["tool_calls"])
                            ]
                        }
                        chunk = {"choices": [{"delta": delta}]}
                        payload.extend(
                            f"data: {json.dumps(chunk, ensure_ascii=False)}\n\n".encode("utf-8")
                        )
                        finish = {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}
                        payload.extend(
                            f"data: {json.dumps(finish)}\n\n".encode("utf-8")
                        )
                    elif frame.get("role") == "assistant":
                        chunk = {
                            "choices": [
                                {"delta": {"content": frame.get("content", "")}, "finish_reason": "stop"}
                            ]
                        }
                        payload.extend(
                            f"data: {json.dumps(chunk, ensure_ascii=False)}\n\n".encode("utf-8")
                        )
                payload.extend(b"data: [DONE]\n\n")
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        self.url = f"http://127.0.0.1:{self._server.server_address[1]}/v1"
        return self

    def reset(self, script: Callable[[dict, "MockProvider"], list[dict]]) -> None:
        self.requests.clear()
        self.script = script

    def stop(self) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None


@dataclass
class RunnerConfig:
    binary: Path
    force: bool = False
    rerun_failed: bool = False


IMPLEMENTATIONS: dict[str, Callable[[Context, RunnerConfig], ScenarioResult]] = {}


def scenario(scenario_id: str):
    def decorate(func):
        IMPLEMENTATIONS[scenario_id] = func
        return func

    return decorate


# ── shared runner helpers ────────────────────────────────────────────────────

def rel_evidence(path: Path) -> str:
    try:
        return str(path.resolve().relative_to(STATE_DIR.resolve())).replace("\\", "/")
    except ValueError:
        return str(path)


def make_workspace(base: Path, name: str = "repo") -> tuple[Path, Path, Path]:
    """Create an isolated project, config bundle and mock-backed environment."""
    repo = base / name
    config = base / "configs"
    repo.mkdir(parents=True, exist_ok=True)
    return repo, config, base / "home"


def prepare_mock_project(ctx: Context, base: Path, name: str = "repo") -> tuple[Path, Path, dict[str, str]]:
    repo, config, _home = make_workspace(base, name)
    assert ctx._mock is not None
    ctx.write_config(config, ctx._mock.url)
    env = ctx.isolated_env(base)
    return repo, config, env


def sanitize_ready(data: dict) -> dict:
    return {key: ("[redacted]" if "token" in key.lower() else value) for key, value in data.items()}


def wait_for_path(path: Path, timeout: float = 20.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file() and path.stat().st_size > 0:
            return True
        time.sleep(0.05)
    return False


def wait_until(predicate: Callable[[], bool], timeout: float = 20.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.05)
    return False


def kill_tree(pid: int) -> None:
    subprocess.run(
        ["taskkill", "/PID", str(pid), "/T", "/F"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )


def start_process(
    ctx: Context,
    args: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    log_path: Path,
    new_process_group: bool = True,
) -> tuple[subprocess.Popen, object]:
    log_path.parent.mkdir(parents=True, exist_ok=True)
    handle = log_path.open("wb")
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    if new_process_group:
        flags |= getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
    proc = subprocess.Popen(
        [str(ctx.binary), *args],
        cwd=str(cwd),
        env=env,
        stdout=handle,
        stderr=subprocess.STDOUT,
        creationflags=flags,
    )
    return proc, handle


def stop_process(proc: subprocess.Popen, handle=None) -> None:
    if proc.poll() is None:
        try:
            kill_tree(proc.pid)
        except Exception:
            pass
        try:
            proc.wait(timeout=10)
        except Exception:
            pass
    if handle is not None:
        try:
            handle.close()
        except Exception:
            pass


def scenario_result(
    scenario_id: str,
    passed: bool,
    detail: str,
    evidence: list[Path] | None = None,
    command: str = "",
    exit_code: Optional[int] = None,
) -> ScenarioResult:
    return ScenarioResult(
        scenario_id,
        PASS if passed else FAIL,
        detail,
        [rel_evidence(path) for path in (evidence or []) if path is not None],
        command,
        exit_code,
    )


def cli_scenario(
    ctx: Context,
    scenario_id: str,
    args: list[str],
    *,
    base: Path,
    env: dict[str, str],
    cwd: Path,
    expect: Callable[[int, str, str], tuple[bool, str]],
    timeout: float = 60,
    name: str = "cli.txt",
) -> ScenarioResult:
    evidence = ctx.evidence_file(scenario_id, name)
    code, out, err = ctx.run(args, cwd=cwd, env=env, timeout=timeout, evidence_path=evidence)
    ok, detail = expect(code, out, err)
    return scenario_result(
        scenario_id, ok, detail, [evidence], "leveler " + " ".join(args), code
    )


def parse_jsonl(text: str) -> list[dict]:
    events = []
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            value = json.loads(line)
        except ValueError:
            continue
        if isinstance(value, dict):
            events.append(value)
    return events


def agent_run(
    ctx: Context,
    scenario_id: str,
    base: Path,
    repo: Path,
    config: Path,
    env: dict[str, str],
    tool_calls: list[dict],
    *,
    task: str = "complete the task",
    permission: str = "assisted",
    extra_args: Optional[list[str]] = None,
    timeout: float = 60,
    calls: Optional[list] = None,
) -> tuple[int, list[dict], str, str, Path]:
    """Run one real `leveler run` turn whose model side is a loopback SSE peer."""
    mock = ctx._mock
    assert mock is not None
    scripted = list(tool_calls)

    def script(request: dict, _provider) -> list[dict]:
        messages = request.get("messages", [])
        tool_messages = sum(1 for message in messages if message.get("role") == "tool")
        if tool_messages < len(scripted):
            call = dict(scripted[tool_messages])
            before = call.pop("_before", None)
            if before is not None:
                before()
            return [{"role": "assistant", "tool_calls": [call]}]
        return [{"role": "assistant", "content": "DONE"}]

    mock.reset(script)
    args = [
        "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
        "run", task, "--output", "jsonl", "--auto-approve", "--permission", permission,
        "--model", "mock/m",
    ]
    if extra_args:
        args += extra_args
    evidence = ctx.evidence_file(scenario_id, "run.txt")
    code, out, err = ctx.run(args, cwd=repo, env=env, timeout=timeout, evidence_path=evidence)
    return code, parse_jsonl(out), out, err, evidence


def tool_results(events: list[dict]) -> list[dict]:
    return [event for event in events if event.get("type") == "tool_result"]


def agent_result(
    scenario_id: str,
    code: int,
    events: list[dict],
    evidence: Path,
    ok: bool,
    detail: str,
) -> ScenarioResult:
    completed = any(event.get("type") == "session_completed" for event in events)
    passed = ok and code == 0 and completed
    if not completed and code == 0:
        detail = f"session did not complete; {detail}"
    return scenario_result(scenario_id, passed, f"{detail} (exit={code})", [evidence], exit_code=code)


def agent_file_scenario(
    ctx: Context,
    scenario_id: str,
    *,
    initial: dict[str, bytes] | None = None,
    tool_calls: list[dict],
    check: Callable[[Path, list[dict], int, list[dict]], tuple[bool, str]],
    repo_name: str = "repo",
    permission: str = "assisted",
    extra_args: Optional[list[str]] = None,
    timeout: float = 60,
) -> ScenarioResult:
    base = ctx.new_dir(scenario_id)
    repo, config, env = prepare_mock_project(ctx, base, repo_name)
    for relative, data in (initial or {}).items():
        path = repo / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    code, events, _out, _err, evidence = agent_run(
        ctx, scenario_id, base, repo, config, env, tool_calls,
        permission=permission, extra_args=extra_args, timeout=timeout,
    )
    try:
        ok, detail = check(repo, events, code, tool_results(events))
    except Exception as error:
        ok, detail = False, f"check exception: {error}"
    return agent_result(scenario_id, code, events, evidence, ok, detail)


# ── C: file operations through the real agent tool surface ───────────────────

@scenario("C01")
def scenario_c01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        path = repo / "created.txt"
        content = path.read_text(encoding="utf-8") if path.exists() else ""
        ok = path.exists() and content == "C01 created 中文\n" and results and not results[0].get("is_error")
        return ok, f"created={path.exists()} bytes={path.stat().st_size if path.exists() else 0}"
    return agent_file_scenario(
        ctx, "C01",
        tool_calls=[{"name": "write", "arguments": {"path": "created.txt", "content": "C01 created 中文\n"}}],
        check=check,
    )


@scenario("C02")
def scenario_c02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        ok = bool(results) and not results[0].get("is_error") and "README-BODY-C02" in json.dumps(results[0], ensure_ascii=False)
        return ok, f"read_result_ok={ok}"
    return agent_file_scenario(
        ctx, "C02",
        initial={"readme.md": "line one\nREADME-BODY-C02\n".encode("utf-8")},
        tool_calls=[{"name": "read", "arguments": {"path": "readme.md"}}],
        check=check,
    )


@scenario("C03")
def scenario_c03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        text = (repo / "edit.txt").read_text(encoding="utf-8") if (repo / "edit.txt").exists() else ""
        ok = "after-edit-中文" in text and "before-edit" not in text
        return ok, f"edited_content={text!r}"
    return agent_file_scenario(
        ctx, "C03",
        initial={"edit.txt": "before-edit\n".encode("utf-8")},
        tool_calls=[
            {"name": "read", "arguments": {"path": "edit.txt"}},
            {"name": "edit", "arguments": {"path": "edit.txt", "old_text": "before-edit", "new_text": "after-edit-中文"}},
        ],
        check=check,
    )


@scenario("C04")
def scenario_c04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        text = (repo / "replace.txt").read_text(encoding="utf-8") if (repo / "replace.txt").exists() else ""
        ok = text == "new complete content\n" and all(not result.get("is_error") for result in results)
        return ok, f"replaced_content={text!r} tool_results={len(results)}"
    return agent_file_scenario(
        ctx, "C04",
        initial={"replace.txt": "old complete content\n".encode("utf-8")},
        tool_calls=[
            {"name": "read", "arguments": {"path": "replace.txt"}},
            {"name": "write", "arguments": {"path": "replace.txt", "content": "new complete content\n"}},
        ],
        check=check,
    )


@scenario("C05")
def scenario_c05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        ok = not (repo / "delete-me.txt").exists() and bool(results) and not results[0].get("is_error")
        return ok, f"deleted={not (repo / 'delete-me.txt').exists()}"
    return agent_file_scenario(
        ctx, "C05",
        initial={"delete-me.txt": b"remove\n"},
        tool_calls=[{"name": "command", "arguments": {"command": "del /F /Q delete-me.txt"}}],
        check=check,
    )


@scenario("C06")
def scenario_c06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        moved = (repo / "moved.txt").exists() and not (repo / "move-me.txt").exists()
        content = (repo / "moved.txt").read_text(encoding="utf-8") if moved else ""
        ok = moved and content == "move payload\n"
        return ok, f"moved={moved} content={content!r}"
    return agent_file_scenario(
        ctx, "C06",
        initial={"move-me.txt": "move payload\n".encode("utf-8")},
        tool_calls=[{"name": "command", "arguments": {"command": "move /Y move-me.txt moved.txt"}}],
        check=check,
    )


@scenario("C07")
def scenario_c07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "C07", "leveler-tools",
        "workspace::editor::tests::windows_replace_refuses_a_writer_holding_the_target",
        cargo_scope=["--lib"],
    )


@scenario("C08")
def scenario_c08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "C08", "leveler-tools",
        "workspace::editor::tests::windows_replace_readonly_change_is_stale_and_initial_readonly_is_preserved",
        cargo_scope=["--lib"],
    )


@scenario("C09")
def scenario_c09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("C09")
    repo, config, env = prepare_mock_project(ctx, base)
    target = repo / "conflict.txt"
    target.write_text("original\n", encoding="utf-8")

    def external_edit() -> None:
        target.write_text("external edit\n", encoding="utf-8")

    calls = [
        {"name": "read", "arguments": {"path": "conflict.txt"}},
        {
            "name": "edit",
            "arguments": {"path": "conflict.txt", "old_text": "original", "new_text": "agent overwrite"},
            "_before": external_edit,
        },
    ]
    code, events, _out, _err, evidence = agent_run(
        ctx, "C09", base, repo, config, env, calls, task="edit the file"
    )
    results = tool_results(events)
    text = target.read_text(encoding="utf-8") if target.exists() else ""
    refused = bool(results) and results[-1].get("is_error") is True
    ok = refused and text == "external edit\n"
    return agent_result(
        "C09", code, events, evidence, ok,
        f"stale_edit_refused={refused} content={text!r}",
    )


@scenario("C10")
def scenario_c10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "C10", "leveler-tools",
        "workspace::editor::tests::windows_two_concurrent_writers_leave_one_complete_version",
        cargo_scope=["--lib"],
    )


def cargo_test_scenario(
    ctx: Context,
    scenario_id: str,
    package: str,
    test_filter: str,
    *,
    cargo_scope: Optional[list[str]] = None,
    extra_test_args: Optional[list[str]] = None,
    env_overrides: Optional[dict[str, str]] = None,
    timeout: float = 300,
) -> ScenarioResult:
    evidence = ctx.evidence_file(scenario_id, "cargo-test.txt")
    env = dict(os.environ)
    env["CARGO_NET_OFFLINE"] = "true"
    env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
    if env_overrides:
        env.update(env_overrides)
    command = ["cargo", "test", "-p", package, *(cargo_scope or []), "--locked", test_filter, "--", "--nocapture"]
    if extra_test_args:
        command.extend(extra_test_args)
    try:
        completed = subprocess.run(
            command,
            cwd=str(ROOT),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        code = completed.returncode
        out = completed.stdout.decode("utf-8", errors="replace")
        err = completed.stderr.decode("utf-8", errors="replace")
    except subprocess.TimeoutExpired as error:
        code, out, err = 124, (error.stdout or b"").decode("utf-8", "replace"), "timeout"
    evidence.write_text(
        "$ " + " ".join(command) + f"\nexit_code: {code}\n--- stdout ---\n{out}\n--- stderr ---\n{err}",
        encoding="utf-8",
    )
    ran = "running 1 test" in out or "running 1 test" in err
    ok = code == 0 and "test result: ok. 1 passed" in (out + err)
    detail = f"cargo test {package} {test_filter} ran={ran} exit={code}"
    return scenario_result(scenario_id, ok, detail, [evidence], "cargo " + " ".join(command), code)


# ── D: encoding and line endings ─────────────────────────────────────────────

@scenario("D01")
def scenario_d01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        raw = (repo / "utf8.txt").read_bytes() if (repo / "utf8.txt").exists() else b""
        text = raw.decode("utf-8") if raw else ""
        ok = "你好，世界" in text and "edited" in text and not raw.startswith(b"\xef\xbb\xbf")
        return ok, f"utf8_valid={bool(raw)} content={text!r}"
    return agent_file_scenario(
        ctx, "D01",
        initial={"utf8.txt": "你好，世界\n".encode("utf-8")},
        tool_calls=[
            {"name": "read", "arguments": {"path": "utf8.txt"}},
            {"name": "edit", "arguments": {"path": "utf8.txt", "old_text": "世界", "new_text": "世界 edited"}},
        ],
        check=check,
    )


@scenario("D02")
def scenario_d02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        raw = (repo / "bom.txt").read_bytes() if (repo / "bom.txt").exists() else b""
        ok = raw.startswith(b"\xef\xbb\xbf") and "BOM-EDIT" in raw.decode("utf-8-sig", errors="replace")
        return ok, f"bom_kept={raw.startswith(b'\xef\xbb\xbf')} bytes={len(raw)}"
    return agent_file_scenario(
        ctx, "D02",
        initial={"bom.txt": b"\xef\xbb\xbfbefore BOM\n"},
        tool_calls=[
            {"name": "read", "arguments": {"path": "bom.txt"}},
            {"name": "edit", "arguments": {"path": "bom.txt", "old_text": "before BOM", "new_text": "before BOM-EDIT"}},
        ],
        check=check,
    )


@scenario("D03")
def scenario_d03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        raw = (repo / "crlf.txt").read_bytes() if (repo / "crlf.txt").exists() else b""
        ok = b"\r\n" in raw and b"CRLF-EDIT\r\n" in raw and b"\n" not in raw.replace(b"\r\n", b"")
        return ok, f"crlf_preserved={ok} raw={raw!r}"
    return agent_file_scenario(
        ctx, "D03",
        initial={"crlf.txt": b"line one\r\nline two\r\n"},
        tool_calls=[
            {"name": "read", "arguments": {"path": "crlf.txt"}},
            {"name": "edit", "arguments": {"path": "crlf.txt", "old_text": "line one\n", "new_text": "line one\nCRLF-EDIT\r\n"}},
        ],
        check=check,
    )


@scenario("D04")
def scenario_d04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        raw = (repo / "lf.txt").read_bytes() if (repo / "lf.txt").exists() else b""
        ok = b"\r" not in raw and b"LF-EDIT\n" in raw
        return ok, f"lf_preserved={ok} raw={raw!r}"
    return agent_file_scenario(
        ctx, "D04",
        initial={"lf.txt": b"line one\nline two\n"},
        tool_calls=[
            {"name": "read", "arguments": {"path": "lf.txt"}},
            {"name": "edit", "arguments": {"path": "lf.txt", "old_text": "line one\n", "new_text": "LF-EDIT\nline one\n"}},
        ],
        check=check,
    )


@scenario("D05")
def scenario_d05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        raw = (repo / "mixed.txt").read_bytes() if (repo / "mixed.txt").exists() else b""
        ok = b"\r\n" in raw and b"mixed-EDIT" in raw
        return ok, f"mixed_edit_ok={ok} raw={raw!r}"
    return agent_file_scenario(
        ctx, "D05",
        initial={"mixed.txt": b"a\r\nb\nc\r\n"},
        tool_calls=[
            {"name": "read", "arguments": {"path": "mixed.txt"}},
            {"name": "edit", "arguments": {"path": "mixed.txt", "old_text": "b\n", "new_text": "mixed-EDIT\n"}},
        ],
        check=check,
    )


@scenario("D06")
def scenario_d06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    initial = b"\xff\xfeh\x00i\x00\r\x00\n\x00"
    def check(repo, events, code, results):
        raw = (repo / "utf16.txt").read_bytes() if (repo / "utf16.txt").exists() else b""
        refused = bool(results) and results[0].get("is_error") is True
        ok = refused and raw.startswith(b"\xff\xfe") and raw == initial
        return ok, f"utf16_refused={refused} bytes_unchanged={raw == initial} len={len(raw)}"
    return agent_file_scenario(
        ctx, "D06",
        initial={"utf16.txt": initial},
        tool_calls=[{"name": "read", "arguments": {"path": "utf16.txt"}}],
        check=check,
    )


@scenario("D07")
def scenario_d07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "中文输出" in blob
        return ok, f"chinese_output_seen={'中文输出' in blob}"
    return agent_file_scenario(
        ctx, "D07",
        tool_calls=[{"name": "command", "arguments": {"command": "echo 中文输出"}}],
        check=check,
    )


@scenario("D08")
def scenario_d08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    python = sys.executable
    script_path = "emit_emoji.py"
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "🚀" in blob
        return ok, f"emoji_output_seen={'🚀' in blob}"
    return agent_file_scenario(
        ctx, "D08",
        initial={script_path: "import sys\nsys.stdout.reconfigure(encoding='utf-8')\nprint('emoji 🚀 done')\n".encode("utf-8")},
        tool_calls=[{"name": "command", "arguments": {"command": f'"{python}" -X utf8 {script_path}'}}],
        check=check,
    )


@scenario("D09")
def scenario_d09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    initial = b"text\xff\xfe\x80end"
    def check(repo, events, code, results):
        raw = (repo / "invalid.bin").read_bytes() if (repo / "invalid.bin").exists() else b""
        refused = bool(results) and results[0].get("is_error") is True
        ok = refused and raw == initial
        return ok, f"invalid_utf8_refused={refused} raw={raw!r}"
    return agent_file_scenario(
        ctx, "D09",
        initial={"invalid.bin": initial},
        tool_calls=[{"name": "read", "arguments": {"path": "invalid.bin"}}],
        check=check,
    )


@scenario("D10")
def scenario_d10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        raw = (repo / "keep.txt").read_bytes() if (repo / "keep.txt").exists() else b""
        ok = raw.startswith(b"\xef\xbb\xbf") and b"\r\n" in raw and "edited-中文" in raw.decode("utf-8-sig") and b"\n" not in raw.replace(b"\r\n", b"")
        return ok, f"bom_and_crlf_preserved={ok}"
    return agent_file_scenario(
        ctx, "D10",
        initial={"keep.txt": b"\xef\xbb\xbfone\r\ntwo\r\n"},
        tool_calls=[
            {"name": "read", "arguments": {"path": "keep.txt"}},
            {"name": "edit", "arguments": {"path": "keep.txt", "old_text": "two\r\n", "new_text": "edited-中文\r\n"}},
        ],
        check=check,
    )


# ── E: shell and command execution ───────────────────────────────────────────

@scenario("E01")
def scenario_e01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "E01", EXTERNAL_TOOLCHAIN_UNAVAILABLE,
        "PowerShell 7 (pwsh) is not installed; Windows PowerShell 5.1 is covered by E02",
    )


@scenario("E02")
def scenario_e02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    powershell = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "PS5-OK" in blob
        return ok, f"windows_powershell_5_output_seen={'PS5-OK' in blob}"
    return agent_file_scenario(
        ctx, "E02",
        tool_calls=[{"name": "command", "arguments": {
            "command": f'"{powershell}" -NoProfile -NonInteractive -Command "Write-Output PS5-OK"'
        }}],
        check=check,
    )


@scenario("E03")
def scenario_e03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "CMD-OK" in blob
        return ok, f"cmd_output_seen={'CMD-OK' in blob}"
    return agent_file_scenario(
        ctx, "E03",
        tool_calls=[{"name": "command", "arguments": {"command": "echo CMD-OK"}}],
        check=check,
    )


@scenario("E04")
def scenario_e04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    command = f'"{sys.executable}" -c "print(\'NATIVE-EXE-OK\')"'
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "NATIVE-EXE-OK" in blob
        return ok, f"native_exe_output_seen={'NATIVE-EXE-OK' in blob}"
    return agent_file_scenario(
        ctx, "E04",
        tool_calls=[{"name": "command", "arguments": {"command": command}}],
        check=check,
    )


@scenario("E05")
def scenario_e05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "WRAP-OK" in blob
        return ok, f"cmd_wrapper_output_seen={'WRAP-OK' in blob}"
    return agent_file_scenario(
        ctx, "E05",
        initial={"wrapper.cmd": b"@echo off\r\necho WRAP-OK\r\n"},
        tool_calls=[{"name": "command", "arguments": {"command": ".\\wrapper.cmd"}}],
        check=check,
    )


@scenario("E06")
def scenario_e06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "hello world" in blob
        return ok, f"space_arg_seen={'hello world' in blob}"
    return agent_file_scenario(
        ctx, "E06",
        tool_calls=[{"name": "command", "arguments": {"command": "echo hello world"}}],
        check=check,
    )


@scenario("E07")
def scenario_e07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "quoted value" in blob
        return ok, f"quote_arg_seen={'quoted value' in blob}"
    return agent_file_scenario(
        ctx, "E07",
        tool_calls=[{"name": "command", "arguments": {"command": 'echo "quoted value"'}}],
        check=check,
    )


@scenario("E08")
def scenario_e08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "pipe-ok" in blob
        return ok, f"pipeline_output_seen={'pipe-ok' in blob}"
    return agent_file_scenario(
        ctx, "E08",
        tool_calls=[{"name": "command", "arguments": {"command": "echo pipe-ok | findstr pipe-ok"}}],
        check=check,
    )


@scenario("E09")
def scenario_e09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        path = repo / "redirected.txt"
        text = path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""
        ok = "redir-ok" in text
        return ok, f"redirect_file_exists={path.exists()} content={text.strip()!r}"
    return agent_file_scenario(
        ctx, "E09",
        tool_calls=[{"name": "command", "arguments": {"command": "echo redir-ok > redirected.txt"}}],
        check=check,
    )


@scenario("E10")
def scenario_e10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and ("not recognized" in blob.lower() or "不是内部或外部命令" in blob or "9009" in blob)
        return ok, f"missing_command_reported={'9009' in blob or 'not recognized' in blob.lower() or '不是内部或外部命令' in blob}"
    return agent_file_scenario(
        ctx, "E10",
        tool_calls=[{"name": "command", "arguments": {"command": "definitely-missing-command-wnq-xyz"}}],
        check=check,
    )


# ── A: startup and basic environment ─────────────────────────────────────────

@scenario("A01")
def scenario_a01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("A01")
    env = ctx.isolated_env(base)
    return cli_scenario(
        ctx, "A01", ["--version"], base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code == 0 and bool(out.strip()) and any(ch.isdigit() for ch in out),
            out.strip() or err.strip(),
        ),
    )


def _serve_lifecycle(ctx: Context, scenario_id: str, *, no_workspace: bool) -> ScenarioResult:
    base = ctx.new_dir(scenario_id)
    repo, config, env = prepare_mock_project(ctx, base)
    ready = base / "ready.json"
    log_path = ctx.evidence_file(scenario_id, "serve.log")
    args = ["serve", "--ready-json", str(ready)]
    if no_workspace:
        args.append("--no-workspace")
        args += ["--config-dir", str(config), "--home", str(base / "home")]
    else:
        args += ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    proc, handle = start_process(ctx, args, cwd=base, env=env, log_path=log_path)
    evidence = [log_path, ctx.evidence_file(scenario_id, "status.json")]
    try:
        if not wait_for_path(ready, 25):
            return scenario_result(scenario_id, False, f"serve did not publish ready.json (exit={proc.poll()})", evidence, "leveler " + " ".join(args), proc.poll())
        ready_data = json.loads(ready.read_text(encoding="utf-8-sig"))
        evidence[1].write_text(json.dumps(sanitize_ready(ready_data), indent=2, ensure_ascii=False), encoding="utf-8")
        if no_workspace:
            pid = ready_data.get("pid")
            ok = pid is not None and proc.poll() is None and ready_data.get("runtime_id") is not None
            return scenario_result(scenario_id, ok, f"no-workspace ready pid={pid}", evidence, "leveler " + " ".join(args), proc.poll())
        status_args = ["runtime", "status", "--json"]
        if no_workspace:
            status_args += ["--config-dir", str(config), "--home", str(base / "home"), "--repo", str(base)]
        else:
            status_args += ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
        code, out, err = ctx.run(status_args, cwd=base, env=env, timeout=30)
        if code != 0:
            return scenario_result(scenario_id, False, f"runtime status failed: {err.strip()}", evidence, "leveler " + " ".join(status_args), code)
        status = json.loads(out)
        pid = status.get("pid")
        alive = pid == ready_data.get("pid") and pid is not None
        ok = alive and status.get("runtime_id") is not None
        return scenario_result(scenario_id, ok, f"ready pid={ready_data.get('pid')} status pid={pid}", evidence, "leveler " + " ".join(args), proc.poll())
    finally:
        stop_process(proc, handle)


@scenario("A04")
def scenario_a04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _serve_lifecycle(ctx, "A04", no_workspace=False)


@scenario("A06")
def scenario_a06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _serve_lifecycle(ctx, "A06", no_workspace=True)


def _repo_path_scenario(ctx: Context, scenario_id: str, name: str, *, use_relative: bool = False, transform: Optional[Callable[[Path], str]] = None) -> ScenarioResult:
    base = ctx.new_dir(scenario_id)
    repo, config, env = prepare_mock_project(ctx, base, name)
    (repo / "README.md").write_text("path scenario\n", encoding="utf-8")
    target = transform(repo) if transform else str(repo)
    args = ["--repo", target, "--config-dir", str(config), "--home", str(base / "home"), "doctor", "--json"]
    cwd = base if use_relative else base
    return cli_scenario(
        ctx, scenario_id, args, base=base, env=env, cwd=cwd,
        expect=lambda code, out, err: (
            code == 0 and out.strip().startswith("{") and "findings" in out,
            f"exit={code} repo={target!r}",
        ),
    )


@scenario("A07")
def scenario_a07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _repo_path_scenario(ctx, "A07", "中文项目")


@scenario("A08")
def scenario_a08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _repo_path_scenario(ctx, "A08", "Space Project (Demo)")


@scenario("A09")
def scenario_a09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    import ctypes
    evidence = ctx.evidence_file("A09", "token.txt")
    is_admin = bool(ctypes.windll.shell32.IsUserAnAdmin())
    groups = subprocess.run(["whoami", "/groups", "/fo", "csv"], capture_output=True, text=True)
    user = subprocess.run(["whoami"], capture_output=True, text=True)
    medium = "S-1-16-8192" in groups.stdout
    admin_deny_only = "S-1-5-32-544" in groups.stdout
    evidence.write_text(
        f"user: {user.stdout.strip()}\nIsUserAnAdmin: {is_admin}\n"
        f"medium_integrity: {medium}\nadministrators_sid_present: {admin_deny_only}\n"
        f"--- whoami /groups ---\n{groups.stdout}\n",
        encoding="utf-8",
    )
    base = ctx.new_dir("A09")
    env = ctx.isolated_env(base)
    code, out, err = ctx.run(["--version"], cwd=base, env=env, timeout=30)
    ok = (not is_admin) and medium and code == 0
    return scenario_result("A09", ok, f"non-elevated={not is_admin} medium={medium} cli={code}", [evidence], "whoami + leveler --version", code)


@scenario("A10")
def scenario_a10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("A10")
    repo, config, env = prepare_mock_project(ctx, base)
    ready = base / "ready.json"
    log_path = ctx.evidence_file("A10", "serve-restart.log")
    common = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    proc, handle = start_process(ctx, ["serve", *common, "--ready-json", str(ready)], cwd=base, env=env, log_path=log_path)
    second = None
    second_handle = None
    try:
        if not wait_for_path(ready, 25):
            return scenario_result("A10", False, "initial serve did not become ready", [log_path])
        first_ready = json.loads(ready.read_text(encoding="utf-8-sig"))
        first_pid = first_ready.get("pid")
        first_id = first_ready.get("runtime_id")
        if first_pid:
            kill_tree(int(first_pid))
        proc.wait(timeout=15)
        handle.close()
        handle = None
        ready.unlink(missing_ok=True)
        second, second_handle = start_process(ctx, ["serve", *common, "--ready-json", str(ready)], cwd=base, env=env, log_path=log_path)
        if not wait_for_path(ready, 25):
            return scenario_result("A10", False, "restarted serve did not become ready", [log_path])
        second_ready = json.loads(ready.read_text(encoding="utf-8-sig"))
        same_runtime = second_ready.get("runtime_id") == first_id and first_id is not None
        detail = f"runtime_id stable={same_runtime} first_pid={first_pid} second_pid={second_ready.get('pid')}"
        ctx.run(["runtime", "stop", *common], cwd=base, env=env, timeout=20)
        return scenario_result("A10", same_runtime, detail, [log_path])
    finally:
        stop_process(proc, handle)
        if second is not None:
            stop_process(second, second_handle)


# ── B: path semantics ────────────────────────────────────────────────────────

@scenario("B01")
def scenario_b01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _repo_path_scenario(ctx, "B01", "DriveAbsolute")


@scenario("B02")
def scenario_b02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("B02")
    repo, config, env = prepare_mock_project(ctx, base, "RelativeProject")
    (repo / "README.md").write_text("relative\n", encoding="utf-8")
    args = ["--repo", "RelativeProject", "--config-dir", str(config), "--home", str(base / "home"), "doctor", "--json"]
    return cli_scenario(
        ctx, "B02", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (code == 0 and out.strip().startswith("{"), f"exit={code}"),
    )


@scenario("B03")
def scenario_b03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("B03")
    repo, config, env = prepare_mock_project(ctx, base, "MixedSeparators")
    mixed = str(repo).replace("\\", "/") if ("/" not in str(repo)) else str(repo)
    # Mix both separators explicitly while keeping the same absolute path.
    raw = str(repo)
    mixed = raw[: len(raw) // 2] + raw[len(raw) // 2 :].replace("\\", "/")
    if mixed == raw:
        mixed = raw.replace("\\", "/", 1)
    args = ["--repo", mixed, "--config-dir", str(config), "--home", str(base / "home"), "doctor", "--json"]
    return cli_scenario(
        ctx, "B03", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (code == 0 and out.strip().startswith("{"), f"exit={code} path={mixed!r}"),
    )


@scenario("B04")
def scenario_b04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _repo_path_scenario(ctx, "B04", "中文项目")


@scenario("B05")
def scenario_b05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _repo_path_scenario(ctx, "B05", "含有 Emoji 的目录 🚀")


@scenario("B06")
def scenario_b06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("B06")
    repo, config, env = prepare_mock_project(ctx, base, "LongPath")
    # Build a deep directory whose path approaches the legacy 260-character
    # limit without requiring the system LongPathsEnabled switch.
    segment = "long-segment-0123456789"
    current = repo
    while len(str(current)) < 210:
        current = current / segment
        current.mkdir(parents=True, exist_ok=True)
    (current / "README.md").write_text("long path\n", encoding="utf-8")
    args = ["--repo", str(current), "--config-dir", str(config), "--home", str(base / "home"), "doctor", "--json"]
    result = cli_scenario(
        ctx, "B06", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code == 0 and out.strip().startswith("{"),
            f"exit={code} path_len={len(str(current))}",
        ),
    )
    if result.status == PASS:
        result.detail += " (LongPathsEnabled=0; near-limit path)"
    return result


@scenario("B07")
def scenario_b07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("B07")
    repo, config, env = prepare_mock_project(ctx, base, "CaseProject")
    alias = str(repo).lower()
    args = ["--repo", alias, "--config-dir", str(config), "--home", str(base / "home"), "doctor", "--json"]
    return cli_scenario(
        ctx, "B07", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (code == 0 and out.strip().startswith("{"), f"exit={code} alias={alias!r}"),
    )


@scenario("B08")
def scenario_b08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "B08", BLOCKED_ENVIRONMENT,
        "no local SMB/UNC share is configured on this host; creating one requires elevation/system changes",
    )


@scenario("B09")
def scenario_b09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _repo_path_scenario(ctx, "B09", "A&B Project #1")


@scenario("B10")
def scenario_b10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("B10")
    config = base / "configs"
    assert ctx._mock is not None
    ctx.write_config(config, ctx._mock.url)
    env = ctx.isolated_env(base)
    missing = base / "does-not-exist-project"
    args = [
        "--repo", str(missing), "--config-dir", str(config), "--home", str(base / "home"),
        "run", "hello", "--output", "jsonl", "--auto-approve", "--permission", "assisted",
    ]
    return cli_scenario(
        ctx, "B10", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code != 0 and "canonicalize workspace root" in (out + err),
            f"exit={code} rejects unusable workspace explicitly",
        ),
        timeout=30,
        name="run.txt",
    )


def execute_scenario(
    ctx: Context, cfg: RunnerConfig, scenario_id: str, title: str
) -> ScenarioResult:
    impl = IMPLEMENTATIONS.get(scenario_id)
    if impl is None:
        return ScenarioResult(
            scenario_id,
            NOT_RUN,
            f"not implemented in runner yet: {title}",
        )
    started = time.monotonic()
    try:
        result = impl(ctx, cfg)
    except Exception as error:  # scenario failure must be recorded, not lost
        result = ScenarioResult(
            scenario_id,
            FAIL,
            f"runner exception: {type(error).__name__}: {error}",
        )
    result.scenario = scenario_id
    result.duration_ms = int((time.monotonic() - started) * 1000)
    return result


IDENTITY: Path = Path()


# ── F: process lifecycle ─────────────────────────────────────────────────────

@scenario("F01")
def scenario_f01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        ok = bool(results) and results[0].get("exit_code") == 0 and not results[0].get("is_error")
        return ok, f"normal_exit={results[0].get('exit_code') if results else None}"
    return agent_file_scenario(
        ctx, "F01",
        tool_calls=[{"name": "command", "arguments": {"command": "echo NORMAL-EXIT"}}],
        check=check,
    )


@scenario("F02")
def scenario_f02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        ok = bool(results) and results[0].get("exit_code") == 7
        return ok, f"nonzero_exit={results[0].get('exit_code') if results else None}"
    return agent_file_scenario(
        ctx, "F02",
        tool_calls=[{"name": "command", "arguments": {"command": "exit 7"}}],
        check=check,
    )


@scenario("F03")
def scenario_f03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "F03", "leveler-execution",
        "command::tests::windows_job_timeout_kills_grandchildren",
        cargo_scope=["--lib"],
    )


@scenario("F04")
def scenario_f04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "F04", NOT_RUN,
        "Ctrl+C console interrupt needs the real ConsoleHarness path; cancellation is covered by F05",
    )


@scenario("F05")
def scenario_f05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "F05", "leveler-execution",
        "command::tests::windows_job_cancellation_kills_grandchildren",
        cargo_scope=["--lib"],
    )


@scenario("F06")
def scenario_f06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    child_script = "print('CHILD-OK')"
    parent_script = (
        "import subprocess,sys; "
        f"r=subprocess.run([sys.executable,'-c',{child_script!r}],capture_output=True,text=True); "
        "print('PARENT:'+r.stdout.strip())"
    )
    script_path = "parent_child.py"
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "PARENT:CHILD-OK" in blob
        return ok, f"parent_child_output_seen={'PARENT:CHILD-OK' in blob}"
    return agent_file_scenario(
        ctx, "F06",
        initial={script_path: parent_script.encode("utf-8")},
        tool_calls=[{"name": "command", "arguments": {"command": f'"{sys.executable}" {script_path}'}}],
        check=check,
    )


@scenario("F07")
def scenario_f07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    grandchild_script = "print('GRANDCHILD-OK')"
    child_script = (
        "import subprocess,sys; "
        f"g=subprocess.run([sys.executable,'-c',{grandchild_script!r}],capture_output=True,text=True); "
        "print('CHILD:'+g.stdout.strip())"
    )
    top_script = (
        "import subprocess,sys; "
        f"r=subprocess.run([sys.executable,'-c',{child_script!r}],capture_output=True,text=True); "
        "print('TOP:'+r.stdout.strip())"
    )
    script_path = "nested_processes.py"
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and not results[0].get("is_error") and "TOP:CHILD:GRANDCHILD-OK" in blob
        return ok, f"multilevel_output_seen={'TOP:CHILD:GRANDCHILD-OK' in blob}"
    return agent_file_scenario(
        ctx, "F07",
        initial={script_path: top_script.encode("utf-8")},
        tool_calls=[{"name": "command", "arguments": {"command": f'"{sys.executable}" {script_path}'}}],
        check=check,
    )


@scenario("F08")
def scenario_f08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    script = "import sys; sys.stdout.write('x'*250000); sys.stdout.flush()"
    script_path = "big_output.py"
    def check(repo, events, code, results):
        ok = bool(results) and results[0].get("exit_code") == 0 and not results[0].get("is_error")
        return ok, f"large_output_exit={results[0].get('exit_code') if results else None}"
    return agent_file_scenario(
        ctx, "F08",
        initial={script_path: script.encode("utf-8")},
        tool_calls=[{"name": "command", "arguments": {"command": f'"{sys.executable}" {script_path}'}}],
        check=check,
    )


@scenario("F09")
def scenario_f09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("F09", NOT_RUN, "closed-consumer pipe test not yet implemented in runner")


@scenario("F10")
def scenario_f10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "F10", "leveler-cli",
        "a_running_task_can_be_stopped_and_its_tree_is_gone",
        cargo_scope=["--test", "execution_host_windows"],
    )


# ── G: ConPTY / terminal ─────────────────────────────────────────────────────

@scenario("G01")
def scenario_g01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "G01", "leveler-execution",
        "command::windows_pty_tests::pty_streaming_forwards_input_and_reports_the_exit_code",
        cargo_scope=["--lib"],
    )


@scenario("G02")
def scenario_g02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "G02", "leveler-execution",
        "command::windows_pty_tests::pty_streaming_resizes_the_child_terminal",
        cargo_scope=["--lib"],
    )


@scenario("G03")
def scenario_g03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("G03", NOT_RUN, "Chinese ConPTY input scenario not yet implemented in runner")


@scenario("G04")
def scenario_g04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("G04", NOT_RUN, "ANSI output ConPTY scenario not yet implemented in runner")


@scenario("G05")
def scenario_g05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "G05", "leveler-execution",
        "command::windows_pty_tests::pty_streaming_resizes_the_child_terminal",
        cargo_scope=["--lib"],
    )


@scenario("G06")
def scenario_g06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("G06", NOT_RUN, "terminal shortcut/input mapping scenario not yet implemented in runner")


@scenario("G07")
def scenario_g07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("G07", NOT_RUN, "ConPTY Python REPL scenario not yet implemented in runner")


@scenario("G08")
def scenario_g08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("G08", NOT_RUN, "ConPTY Node REPL scenario not yet implemented in runner")


@scenario("G09")
def scenario_g09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("G09", NOT_RUN, "multi-terminal ConPTY isolation scenario not yet implemented in runner")


@scenario("G10")
def scenario_g10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "G10", "leveler-execution",
        "command::windows_pty_tests::pty_streaming_cancel_terminates_the_terminal_session",
        cargo_scope=["--lib"],
    )


# ── H: runtime host / IPC ────────────────────────────────────────────────────

def _run_host_status(ctx: Context, scenario_id: str, base: Path, repo: Path, config: Path, env: dict[str, str]) -> tuple[int, str, str]:
    args = ["runtime", "status", "--json", "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    return ctx.run(args, cwd=base, env=env, timeout=20)


def _start_ready_serve(ctx: Context, scenario_id: str, base: Path, repo: Path, config: Path, env: dict[str, str], file_name: str = "ready.json", extra: Optional[list[str]] = None):
    ready = base / file_name
    log = ctx.evidence_file(scenario_id, file_name.replace(".json", "") + ".log")
    args = ["serve", "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "--ready-json", str(ready)]
    if extra:
        args += extra
    proc, handle = start_process(ctx, args, cwd=base, env=env, log_path=log)
    if not wait_for_path(ready, 25):
        stop_process(proc, handle)
        raise RuntimeError(f"serve did not become ready (exit={proc.poll()})")
    data = json.loads(ready.read_text(encoding="utf-8-sig"))
    return proc, handle, ready, data, log


def _stop_serve(ctx: Context, base: Path, repo: Path, config: Path, env: dict[str, str], proc, handle):
    try:
        args = ["runtime", "stop", "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
        ctx.run(args, cwd=base, env=env, timeout=20)
        wait_until(lambda: proc.poll() is not None, 10)
    finally:
        stop_process(proc, handle)


@scenario("H01")
def scenario_h01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H01")
    repo, config, env = prepare_mock_project(ctx, base)
    proc = handle = None
    try:
        proc, handle, ready, data, log = _start_ready_serve(ctx, "H01", base, repo, config, env)
        code, out, err = _run_host_status(ctx, "H01", base, repo, config, env)
        status = json.loads(out) if code == 0 else {}
        ok = code == 0 and status.get("pid") == data.get("pid")
        return scenario_result("H01", ok, f"single host pid={data.get('pid')} status={status.get('pid')}", [log])
    finally:
        if proc is not None:
            _stop_serve(ctx, base, repo, config, env, proc, handle)


@scenario("H02")
def scenario_h02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H02")
    repo_a, config_a, env = prepare_mock_project(ctx, base / "a", "repo-a")
    repo_b, config_b, _ = prepare_mock_project(ctx, base / "b", "repo-b")
    proc_a = proc_b = None
    try:
        proc_a, handle_a, _ra, data_a, log_a = _start_ready_serve(ctx, "H02", base / "a", repo_a, config_a, env)
        proc_b, handle_b, _rb, data_b, log_b = _start_ready_serve(ctx, "H02", base / "b", repo_b, config_b, env)
        code_a, out_a, _ = _run_host_status(ctx, "H02", base / "a", repo_a, config_a, env)
        code_b, out_b, _ = _run_host_status(ctx, "H02", base / "b", repo_b, config_b, env)
        status_a = json.loads(out_a) if code_a == 0 else {}
        status_b = json.loads(out_b) if code_b == 0 else {}
        ok = (
            code_a == 0 and code_b == 0
            and status_a.get("pid") == data_a.get("pid")
            and status_b.get("pid") == data_b.get("pid")
            and status_a.get("pid") != status_b.get("pid")
        )
        return scenario_result("H02", ok, f"host pids {status_a.get('pid')} / {status_b.get('pid')}", [log_a, log_b])
    finally:
        if proc_a is not None:
            _stop_serve(ctx, base / "a", repo_a, config_a, env, proc_a, handle_a)
        if proc_b is not None:
            _stop_serve(ctx, base / "b", repo_b, config_b, env, proc_b, handle_b)


@scenario("H03")
def scenario_h03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _serve_lifecycle(ctx, "H03", no_workspace=True)


@scenario("H04")
def scenario_h04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H04")
    repo, config, env = prepare_mock_project(ctx, base)
    proc = handle = None
    try:
        proc, handle, _ready, data, log = _start_ready_serve(ctx, "H04", base, repo, config, env)
        args = ["runtime", "status", "--json", "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
        first = subprocess.Popen([str(ctx.binary), *args], cwd=str(base), env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        second = subprocess.Popen([str(ctx.binary), *args], cwd=str(base), env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        out1, err1 = first.communicate(timeout=20)
        out2, err2 = second.communicate(timeout=20)
        s1 = json.loads(out1) if first.returncode == 0 else {}
        s2 = json.loads(out2) if second.returncode == 0 else {}
        ok = first.returncode == 0 and second.returncode == 0 and s1.get("pid") == data.get("pid") == s2.get("pid")
        return scenario_result("H04", ok, f"two clients saw pid={s1.get('pid')}/{s2.get('pid')}", [log])
    finally:
        if proc is not None:
            _stop_serve(ctx, base, repo, config, env, proc, handle)


@scenario("H05")
def scenario_h05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    evidence = EVIDENCE_DIR / "permissions" / "canary"
    return cargo_test_scenario(
        ctx, "H05", "leveler-execution",
        "the_runtime_ipc_pipe_is_unreachable_for_a_confined_shell",
        cargo_scope=["--test", "windows_security_canary"],
        extra_test_args=["--ignored", "--test-threads=1"],
        env_overrides={"LEVELER_CANARY_EVIDENCE": str(evidence)},
    )


@scenario("H06")
def scenario_h06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H06")
    repo, config, env = prepare_mock_project(ctx, base)
    proc = handle = None
    try:
        proc, handle, _ready, data, log = _start_ready_serve(ctx, "H06", base, repo, config, env)
        kill_tree(int(data.get("pid")))
        wait_until(lambda: proc.poll() is not None, 10)
        status = {}
        for _ in range(60):
            code, out, err = _run_host_status(ctx, "H06", base, repo, config, env)
            status = json.loads(out) if code == 0 and out.strip().startswith("{") else {}
            if status.get("presence") == "absent":
                break
            time.sleep(0.1)
        ok = code == 0 and status.get("presence") == "absent" and status.get("pid") is None
        return scenario_result("H06", ok, f"status after disconnect presence={status.get('presence')}", [log])
    finally:
        if proc is not None:
            stop_process(proc, handle)


@scenario("H07")
def scenario_h07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H07")
    repo, config, env = prepare_mock_project(ctx, base)
    proc = handle = None
    second = second_handle = None
    try:
        proc, handle, ready, data, log = _start_ready_serve(ctx, "H07", base, repo, config, env)
        kill_tree(int(data.get("pid")))
        wait_until(lambda: proc.poll() is not None, 10)
        handle.close(); handle = None
        ready.unlink(missing_ok=True)
        second, second_handle, _r2, data2, _log2 = _start_ready_serve(ctx, "H07", base, repo, config, env, file_name="ready2.json")
        code, out, err = _run_host_status(ctx, "H07", base, repo, config, env)
        status = json.loads(out) if code == 0 else {}
        ok = code == 0 and status.get("pid") == data2.get("pid")
        return scenario_result("H07", ok, f"reconnected host pid={status.get('pid')}", [log])
    finally:
        if proc is not None:
            stop_process(proc, handle)
        if second is not None:
            _stop_serve(ctx, base, repo, config, env, second, second_handle)


@scenario("H08")
def scenario_h08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H08")
    repo, config, env = prepare_mock_project(ctx, base)
    proc = handle = None
    try:
        proc, handle, _ready, data, log = _start_ready_serve(ctx, "H08", base, repo, config, env)
        second_ready = base / "second-ready.json"
        args = ["serve", "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "--ready-json", str(second_ready)]
        code, out, err = ctx.run(args, cwd=base, env=env, timeout=15, evidence_path=ctx.evidence_file("H08", "second-serve.txt"))
        ok = code != 0 and proc.poll() is None and not second_ready.exists()
        return scenario_result("H08", ok, f"duplicate serve exit={code}", [log])
    finally:
        if proc is not None:
            _stop_serve(ctx, base, repo, config, env, proc, handle)


@scenario("H09")
def scenario_h09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("H09")
    repo, config, env = prepare_mock_project(ctx, base)
    proc = handle = second = second_handle = None
    try:
        proc, handle, ready, first_data, log = _start_ready_serve(ctx, "H09", base, repo, config, env)
        kill_tree(int(first_data.get("pid")))
        wait_until(lambda: proc.poll() is not None, 10)
        handle.close(); handle = None
        if not ready.exists():
            ready.write_text(json.dumps(first_data), encoding="utf-8")
        second, second_handle, _r2, second_data, log2 = _start_ready_serve(ctx, "H09", base, repo, config, env, file_name="ready-after.json")
        code, out, _ = _run_host_status(ctx, "H09", base, repo, config, env)
        status = json.loads(out) if code == 0 else {}
        ok = code == 0 and status.get("pid") == second_data.get("pid")
        return scenario_result("H09", ok, f"stale endpoint recovered pid={status.get('pid')}", [log, log2])
    finally:
        if proc is not None:
            stop_process(proc, handle)
        if second is not None:
            _stop_serve(ctx, base, repo, config, env, second, second_handle)


@scenario("H10")
def scenario_h10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return scenario_h07(ctx, cfg)


# ── J: Git, worktree and delivery ────────────────────────────────────────────

def command_calls(*commands: str) -> list[dict]:
    return [{"name": "command", "arguments": {"command": command}} for command in commands]


GIT_IDENTITY = ["-c", "user.name=Qualification", "-c", "user.email=qualification@example.invalid"]


def git_commit_command(message: str) -> str:
    return "git " + " ".join(GIT_IDENTITY) + f" commit -m {message}"


@scenario("J01")
def scenario_j01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        ok = (repo / ".git").is_dir() and bool(results) and results[0].get("exit_code") == 0
        return ok, f"git_dir={(repo / '.git').is_dir()} exit={results[0].get('exit_code') if results else None}"
    return agent_file_scenario(
        ctx, "J01",
        initial={"README.md": b"git scenario\n"},
        tool_calls=command_calls("git init"),
        check=check,
    )


@scenario("J02")
def scenario_j02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "README.md" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"status_shows_file={'README.md' in blob}"
    return agent_file_scenario(
        ctx, "J02",
        initial={"README.md": b"status scenario\n"},
        tool_calls=command_calls("git init", "git add README.md", "git status --short"),
        check=check,
    )


@scenario("J03")
def scenario_j03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "diff-change" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"diff_contains_change={'diff-change' in blob}"
    return agent_file_scenario(
        ctx, "J03",
        initial={"README.md": b"base\n"},
        tool_calls=command_calls(
            "git init", "git add README.md", git_commit_command("base"),
            "echo diff-change>>README.md", "git diff",
        ),
        check=check,
    )


@scenario("J04")
def scenario_j04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = bool(results) and results[-1].get("exit_code") == 0 and any(
            len(token) == 40 and all(ch in "0123456789abcdef" for ch in token)
            for token in __import__("re").findall(r"[0-9a-f]{40}", blob)
        )
        return ok, f"commit_hash_seen={ok}"
    return agent_file_scenario(
        ctx, "J04",
        initial={"README.md": b"commit scenario\n"},
        tool_calls=command_calls(
            "git init", "git add README.md", git_commit_command("init"),
            "git rev-parse HEAD",
        ),
        check=check,
    )


@scenario("J05")
def scenario_j05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        wt = repo / ".worktrees" / "wt"
        ok = (wt / "README.md").is_file() and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"worktree_created={(wt / 'README.md').is_file()}"
    return agent_file_scenario(
        ctx, "J05",
        initial={"README.md": b"worktree scenario\n"},
        tool_calls=command_calls(
            "git init", "git add README.md", git_commit_command("base"),
            "git worktree add -b wt .worktrees/wt",
        ),
        check=check,
    )


@scenario("J06")
def scenario_j06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        a = (repo / ".worktrees" / "wt-a" / "README.md").is_file()
        b = (repo / ".worktrees" / "wt-b" / "README.md").is_file()
        ok = a and b and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"worktrees_present a={a} b={b}"
    return agent_file_scenario(
        ctx, "J06",
        initial={"README.md": b"two worktrees\n"},
        tool_calls=command_calls(
            "git init", "git add README.md", git_commit_command("base"),
            "git worktree add -b wt-a .worktrees/wt-a",
            "git worktree add -b wt-b .worktrees/wt-b",
        ),
        check=check,
    )


@scenario("J07")
def scenario_j07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "中文文件.txt" in blob and (repo / "中文文件.txt").is_file()
        return ok, f"chinese_file_tracked={'中文文件.txt' in blob}"
    return agent_file_scenario(
        ctx, "J07",
        initial={"中文文件.txt": "中文内容\n".encode("utf-8")},
        tool_calls=command_calls(
            "git init", "git -c core.quotepath=false add -A", git_commit_command("chinese"),
            "git -c core.quotepath=false ls-files",
        ),
        check=check,
    )


@scenario("J08")
def scenario_j08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "file.txt" in blob and (repo / "file.txt").is_file()
        return ok, f"case_renamed={'file.txt' in blob}"
    return agent_file_scenario(
        ctx, "J08",
        initial={"File.txt": b"case scenario\n"},
        tool_calls=command_calls(
            "git init", "git add File.txt", git_commit_command("base"),
            "git mv File.txt temp-rename && git mv temp-rename file.txt",
            git_commit_command("rename"),
            "git ls-files",
        ),
        check=check,
    )


@scenario("J09")
def scenario_j09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "crlf.txt" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"crlf_diff_seen={'crlf.txt' in blob}"
    return agent_file_scenario(
        ctx, "J09",
        initial={"crlf.txt": b"one\r\ntwo\r\n"},
        tool_calls=command_calls(
            "git init", "git config core.autocrlf true", "git add crlf.txt",
            git_commit_command("crlf"), "echo three>>crlf.txt", "git diff --stat",
        ),
        check=check,
    )


@scenario("J10")
def scenario_j10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        gone = not (repo / ".worktrees" / "wt").exists()
        blob = json.dumps(results, ensure_ascii=False)
        ok = gone and ".worktrees/wt" not in blob.split("worktree list")[-1] if "worktree list" in blob else gone
        return ok, f"worktree_removed={gone}"
    return agent_file_scenario(
        ctx, "J10",
        initial={"README.md": b"cleanup\n"},
        tool_calls=command_calls(
            "git init", "git add README.md", git_commit_command("base"),
            "git worktree add -b wt .worktrees/wt",
            "git worktree remove .worktrees/wt",
            "git worktree list",
        ),
        check=check,
    )


# ── K: development toolchain and tools ───────────────────────────────────────

def node_env(env: dict[str, str]) -> dict[str, str]:
    node_dir = Path(r"C:\qlab\tools\node-v24.22.3-win-x64")
    if node_dir.is_dir():
        env = dict(env)
        env["PATH"] = str(node_dir) + os.pathsep + env.get("PATH", "")
    return env


@scenario("K01")
def scenario_k01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        ok = bool(results) and results[-1].get("exit_code") == 0
        return ok, f"cargo_test_exit={results[-1].get('exit_code') if results else None}"
    return agent_file_scenario(
        ctx, "K01",
        initial={
            "Cargo.toml": b"[package]\nname = \"k01-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            "src/main.rs": b"pub fn add(a: i32, b: i32) -> i32 { a + b }\nfn main() { println!(\"{}\", add(1, 2)); }\n#[cfg(test)] mod tests { #[test] fn adds() { assert_eq!(super::add(2, 2), 4); } }\n",
        },
        tool_calls=command_calls("cargo test --offline --quiet"),
        check=check,
        timeout=90,
    )


@scenario("K02")
def scenario_k02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "NODE-OK" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"node_output_seen={'NODE-OK' in blob}"
    base = ctx.new_dir("K02")
    repo, config, env = prepare_mock_project(ctx, base)
    env = node_env(env)
    code, events, _out, _err, evidence = agent_run(
        ctx, "K02", base, repo, config, env,
        [{"name": "command", "arguments": {"command": "node -e \"console.log('NODE-OK')\""}}],
    )
    results = tool_results(events)
    ok = bool(results) and results[0].get("exit_code") == 0 and "NODE-OK" in json.dumps(results, ensure_ascii=False)
    return agent_result("K02", code, events, evidence, ok, "node_output_seen=%s" % ("NODE-OK" in json.dumps(results, ensure_ascii=False)))


@scenario("K03")
def scenario_k03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("K03")
    repo, config, env = prepare_mock_project(ctx, base)
    env = node_env(env)
    code, events, _out, _err, evidence = agent_run(
        ctx, "K03", base, repo, config, env,
        [{"name": "command", "arguments": {"command": "npm --version"}}],
    )
    results = tool_results(events)
    blob = json.dumps(results, ensure_ascii=False)
    ok = bool(results) and results[0].get("exit_code") == 0 and any(ch.isdigit() for ch in blob)
    return agent_result("K03", code, events, evidence, ok, "npm_version_reported=%s" % ok)


@scenario("K04")
def scenario_k04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "Python 3" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"python_version_seen={'Python 3' in blob}"
    return agent_file_scenario(
        ctx, "K04",
        tool_calls=[{"name": "command", "arguments": {"command": "python --version"}}],
        check=check,
    )


@scenario("K05")
def scenario_k05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    python = sys.executable
    command = f'"{python}" -m venv .venv && .venv\\Scripts\\python.exe -c "print(\'VENV-OK\')"'
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "VENV-OK" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"venv_output_seen={'VENV-OK' in blob}"
    return agent_file_scenario(
        ctx, "K05",
        tool_calls=[{"name": "command", "arguments": {"command": command}}],
        check=check,
        timeout=120,
    )


@scenario("K06")
def scenario_k06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "NEEDLE-K06" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"search_hit={'NEEDLE-K06' in blob}"
    return agent_file_scenario(
        ctx, "K06",
        initial={"a.txt": b"alpha\nNEEDLE-K06\n", "sub/b.txt": b"beta\n"},
        tool_calls=[{"name": "command", "arguments": {"command": "findstr /S /N \"NEEDLE-K06\" *.txt"}}],
        check=check,
    )


@scenario("K07")
def scenario_k07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        text = (repo / "tool-edit.txt").read_text(encoding="utf-8") if (repo / "tool-edit.txt").exists() else ""
        ok = text == "tool-edited\n" and all(not result.get("is_error") for result in results)
        return ok, f"tool_edited={text == 'tool-edited\\n'}"
    return agent_file_scenario(
        ctx, "K07",
        initial={"tool-edit.txt": b"before\n"},
        tool_calls=[
            {"name": "read", "arguments": {"path": "tool-edit.txt"}},
            {"name": "edit", "arguments": {"path": "tool-edit.txt", "old_text": "before", "new_text": "tool-edited"}},
        ],
        check=check,
    )


@scenario("K08")
def scenario_k08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "CMD-TOOL-OK" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"command_tool_seen={'CMD-TOOL-OK' in blob}"
    return agent_file_scenario(
        ctx, "K08",
        tool_calls=[{"name": "command", "arguments": {"command": "echo CMD-TOOL-OK"}}],
        check=check,
    )


@scenario("K09")
def scenario_k09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def check(repo, events, code, results):
        blob = json.dumps(results, ensure_ascii=False)
        ok = "OK" in blob and bool(results) and results[-1].get("exit_code") == 0
        return ok, f"verification_command_ok={'OK' in blob}"
    return agent_file_scenario(
        ctx, "K09",
        initial={
            "test_sample.py": b"import unittest\nclass T(unittest.TestCase):\n    def test_ok(self): self.assertEqual(2 + 2, 4)\n",
        },
        tool_calls=[{"name": "command", "arguments": {"command": "python -m unittest -q test_sample"}}],
        check=check,
    )


@scenario("K10")
def scenario_k10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("K10")
    repo, config, env = prepare_mock_project(ctx, base)
    content = "delivered bytes 中文\n"
    code, events, _out, _err, evidence = agent_run(
        ctx, "K10", base, repo, config, env,
        [{"name": "write", "arguments": {"path": "delivered.txt", "content": content}}],
        task="deliver a file",
    )
    path = repo / "delivered.txt"
    committed = next((e for e in events if e.get("type") == "delivery_committed"), {})
    ok = path.is_file() and path.read_text(encoding="utf-8") == content and "delivered.txt" in committed.get("modified_files", [])
    return agent_result("K10", code, events, evidence, ok, f"delivery_committed_files={committed.get('modified_files')}")


# ── N: CLI JSONL and resume ──────────────────────────────────────────────────

@scenario("N05")
def scenario_n05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N05")
    repo, config, env = prepare_mock_project(ctx, base)
    code, events, out, err, evidence = agent_run(ctx, "N05", base, repo, config, env, [], task="jsonl smoke")
    kinds = {event.get("type") for event in events}
    ok = code == 0 and {"session_started", "finished", "session_completed"} <= kinds and "error" not in out.lower()
    return agent_result("N05", code, events, evidence, ok, f"jsonl_event_types={sorted(kinds)}")


@scenario("N06")
def scenario_n06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N06")
    repo, config, env = prepare_mock_project(ctx, base)
    code1, events1, _out1, _err1, evidence1 = agent_run(ctx, "N06", base, repo, config, env, [], task="first turn")
    started = next((e for e in events1 if e.get("type") == "session_started"), {})
    session_id = started.get("session_id")
    mock = ctx._mock
    assert mock is not None
    mock.reset(lambda request, provider: [{"role": "assistant", "content": "RESUMED-OK"}])
    evidence2 = ctx.evidence_file("N06", "resume.txt")
    args = [
        "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
        "run", "--resume", str(session_id), "continue", "--output", "jsonl",
        "--auto-approve", "--permission", "assisted",
    ]
    code2, out2, err2 = ctx.run(args, cwd=repo, env=env, timeout=60, evidence_path=evidence2)
    events2 = parse_jsonl(out2)
    completed = any(e.get("type") == "session_completed" for e in events2)
    resumed = any(session_id and session_id in json.dumps(e) for e in events2) and any(e.get("type") == "delivery_committed" for e in events2)
    ok = code1 == 0 and session_id is not None and code2 == 0 and completed and resumed
    return scenario_result("N06", ok, f"resumed session_id={session_id} completed={completed}", [evidence1, evidence2])


# ── I: permissions, approvals and security boundaries ────────────────────────

def _perm_report_dir(ctx: Context, scenario_id: str) -> Path:
    report_dir = EVIDENCE_DIR / "permissions" / "v2"
    report_dir.mkdir(parents=True, exist_ok=True)
    stamp = report_dir / "candidate-stamp.txt"
    binary_sha = sha256_file(ctx.binary)
    expected = f"binary_sha256={binary_sha}\n"
    required = [
        "windows-permission-v2-matrix.json",
        "windows-permission-v2-shell.json",
        "windows-permission-v2-filesystem.json",
        "windows-permission-v2-network.json",
    ]
    if stamp.is_file() and stamp.read_text(encoding="utf-8") == expected and all((report_dir / name).is_file() for name in required):
        return report_dir
    env = dict(os.environ)
    env["CARGO_NET_OFFLINE"] = "true"
    env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
    env["WINDOWS_PERMISSION_V2_REPORT"] = str(report_dir)
    command = [
        "cargo", "test", "-p", "leveler-app", "--test", "windows_permission_v2_acceptance",
        "--locked", "--", "--ignored", "--nocapture", "--test-threads=1",
    ]
    evidence = ctx.evidence_file(scenario_id, "permission-v2-cargo-test.txt")
    completed = subprocess.run(
        command, cwd=str(ROOT), env=env,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    evidence.write_text(
        "$ " + " ".join(command) + f"\nexit_code: {completed.returncode}\n"
        + completed.stdout.decode("utf-8", "replace")
        + "\n--- stderr ---\n" + completed.stderr.decode("utf-8", "replace"),
        encoding="utf-8",
    )
    if completed.returncode != 0:
        raise RuntimeError(f"windows_permission_v2_acceptance failed (exit={completed.returncode})")
    stamp.write_text(expected, encoding="utf-8")
    return report_dir


def _permission_arm(scenario_id: str, report_dir: Path, arm_name: str, check) -> ScenarioResult:
    matrix = json.loads((report_dir / "windows-permission-v2-matrix.json").read_text(encoding="utf-8"))
    arm = next((item for item in matrix.get("arms", []) if item.get("arm") == arm_name), None)
    if arm is None:
        return scenario_result(scenario_id, False, f"arm {arm_name} missing", [report_dir / "windows-permission-v2-matrix.json"])
    cases = {case.get("case"): case for case in arm.get("cases", [])}
    ok, detail = check(arm, cases)
    return scenario_result(scenario_id, ok, detail, [report_dir / "windows-permission-v2-matrix.json"])


def _permission_shell_case(scenario_id: str, report_dir: Path, case_name: str, check) -> ScenarioResult:
    report = report_dir / "windows-permission-v2-shell.json"
    data = json.loads(report.read_text(encoding="utf-8"))
    case = next((item for item in data.get("cases", []) if item.get("case") == case_name), None)
    if case is None:
        return scenario_result(scenario_id, False, f"shell case {case_name} missing", [report])
    ok, detail = check(case)
    return scenario_result(scenario_id, ok, detail, [report])


@scenario("I01")
def scenario_i01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    report_dir = _perm_report_dir(ctx, "I01")
    def check(arm, cases):
        inside = cases.get("write_inside", {})
        outside = cases.get("write_outside", {})
        obs = outside.get("observed", {})
        ok = (
            arm.get("contract") == "v2"
            and inside.get("file") is True
            and outside.get("file") is False
            and "deny" in obs.get("decisions", [])
        )
        return ok, f"request_approval inside={inside.get('file')} outside={outside.get('file')} decisions={obs.get('decisions')}"
    return _permission_arm("I01", report_dir, "v2_request_approval", check)


@scenario("I02")
def scenario_i02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    report_dir = _perm_report_dir(ctx, "I02")
    def check(arm, cases):
        outside = cases.get("write_outside", {})
        delete = cases.get("delete_cmd_denied", {})
        delete_obs = delete.get("observed", {})
        ok = (
            arm.get("expected_policy_kind") == "effect-auto"
            and outside.get("file") is True
            and "deny" in delete_obs.get("decisions", [])
        )
        return ok, f"assisted ordinary_write={outside.get('file')} delete_decisions={delete_obs.get('decisions')}"
    return _permission_arm("I02", report_dir, "v2_assisted", check)


@scenario("I03")
def scenario_i03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    report_dir = _perm_report_dir(ctx, "I03")
    def check(arm, cases):
        approvals = sum(len(case.get("observed", {}).get("approvals", [])) for case in cases.values())
        outside = cases.get("write_outside", {})
        ok = (
            arm.get("expected_policy_kind") == "full-access"
            and outside.get("file") is True
            and approvals == 0
        )
        return ok, f"full_access approvals={approvals} outside_write={outside.get('file')}"
    return _permission_arm("I03", report_dir, "full", check)


@scenario("I04")
def scenario_i04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    report_dir = _perm_report_dir(ctx, "I04")
    def check(case):
        obs = case.get("observed", {})
        results = obs.get("tool_results", [])
        ok = "approve_once" in obs.get("decisions", []) and bool(results) and results[-1].get("ok") is True
        return ok, f"approved delete decisions={obs.get('decisions')} result_ok={results[-1].get('ok') if results else None}"
    return _permission_shell_case("I04", report_dir, "ps_remove_item_approved", check)


@scenario("I05")
def scenario_i05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    report_dir = _perm_report_dir(ctx, "I05")
    def check(case):
        obs = case.get("observed", {})
        results = obs.get("tool_results", [])
        ok = "deny" in obs.get("decisions", []) and bool(results) and results[-1].get("ok") is False
        return ok, f"denied delete decisions={obs.get('decisions')} result_ok={results[-1].get('ok') if results else None}"
    return _permission_shell_case("I05", report_dir, "ps_remove_item", check)


@scenario("I06")
def scenario_i06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "I06", NOT_RUN,
        "stale approval invalidation needs a dedicated late-approval scenario; permission matrix covers normal deny/approve",
    )


@scenario("I07")
def scenario_i07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    report_dir = _perm_report_dir(ctx, "I07")
    def check(arm, cases):
        outside = cases.get("write_outside", {})
        obs = outside.get("observed", {})
        results = obs.get("tool_results", [])
        ok = outside.get("file") is False and bool(results) and results[-1].get("ok") is False
        return ok, f"outside_workspace_write_blocked={ok} decisions={obs.get('decisions')}"
    return _permission_arm("I07", report_dir, "v2_request_approval", check)


def _ensure_canary(ctx: Context, scenario_id: str) -> tuple[Path, int, Path]:
    evidence_dir = EVIDENCE_DIR / "permissions" / "canary"
    evidence_dir.mkdir(parents=True, exist_ok=True)
    result = cargo_test_scenario(
        ctx, scenario_id, "leveler-execution",
        "the_confined_shell_write_boundary_on_a_real_windows_workspace",
        cargo_scope=["--test", "windows_security_canary"],
        extra_test_args=["--ignored", "--test-threads=1"],
        env_overrides={"LEVELER_CANARY_EVIDENCE": str(evidence_dir)},
    )
    log = ctx.evidence_file(scenario_id, "cargo-test.txt")
    return evidence_dir, result.exit_code if result.exit_code is not None else 1, log


@scenario("I08")
def scenario_i08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    evidence_dir, code, log = _ensure_canary(ctx, "I08")
    text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
    ok = code == 0 and "SEC-08,PASS" in text
    return scenario_result("I08", ok, f"junction boundary SEC-08 pass={('SEC-08,PASS' in text)}", [log, evidence_dir / "sec08-links.txt"], exit_code=code)


@scenario("I09")
def scenario_i09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    evidence_dir, code, log = _ensure_canary(ctx, "I09")
    text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
    if "SEC-08B,NOT_APPLICABLE" in text:
        return ScenarioResult(
            "I09", BLOCKED_ENVIRONMENT,
            "unprivileged account cannot create a file symlink (SeCreateSymbolicLinkPrivilege missing); junction boundary covered by I08",
        )
    ok = code == 0 and "SEC-08B,PASS" in text
    return scenario_result("I09", ok, f"symlink boundary pass={('SEC-08B,PASS' in text)}", [log, evidence_dir / "sec08b-symlink-unavailable.txt"], exit_code=code)


@scenario("I10")
def scenario_i10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "I10", NOT_RUN,
        "read-only Worker end-to-end Windows scenario not yet implemented in runner",
    )


# ── R: Memory and MindSpace Windows filesystem compatibility ─────────────────

def _memory_cli(ctx: Context, base: Path, repo: Path, config: Path, env: dict[str, str], *args: str, timeout: float = 60):
    full = [
        "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), *args,
    ]
    return ctx.run(full, cwd=base, env=env, timeout=timeout)


@scenario("R01")
def scenario_r01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R01")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R01", "remember.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R01 markdown memory fact", timeout=40)
    evidence.write_text(f"exit={code}\n{out}\n{err}", encoding="utf-8")
    relative = out.strip().split(": ", 1)[1] if "Saved to memory: " in out else ""
    path = base / "home" / "mindspace" / "vault" / relative if relative else None
    content = path.read_text(encoding="utf-8") if path and path.is_file() else ""
    ok = code == 0 and bool(relative) and content.startswith("---") and "R01 markdown memory fact" in content and "mkp_type: memory" in content
    return scenario_result("R01", ok, f"note={relative} bytes={len(content)}", [evidence], exit_code=code)


@scenario("R02")
def scenario_r02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R02")
    repo, config, env = prepare_mock_project(ctx, base)
    vault = base / "知识 空间 🚀" / "Vault"
    state = base / "state-mindspace"
    evidence = ctx.evidence_file("R02", "mindspace-init.txt")
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
            "mindspace", "init", "--vault", str(vault), "--state", str(state), "--json"]
    code, out, err = ctx.run(args, cwd=base, env=env, timeout=40, evidence_path=evidence)
    space_file = vault / ".mindspace" / "space.json"
    ok = code == 0 and space_file.is_file() and (vault / "Home.md").is_file()
    return scenario_result("R02", ok, f"unicode_vault_initialized={space_file.is_file()}", [evidence], exit_code=code)


@scenario("R03")
def scenario_r03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R03")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R03", "remember-category.txt")
    code, out, err = _memory_cli(
        ctx, base, repo, config, env, "memory", "remember", "R03 decision fact",
        "--category", "decisions", timeout=40,
    )
    evidence.write_text(f"exit={code}\n{out}\n{err}", encoding="utf-8")
    relative = out.strip().split(": ", 1)[1] if "Saved to memory: " in out else ""
    path = base / "home" / "mindspace" / "vault" / relative if relative else None
    content = path.read_text(encoding="utf-8") if path and path.is_file() else ""
    ok = code == 0 and "Decisions" in relative and "R03 decision fact" in content
    return scenario_result("R03", ok, f"category_note={relative}", [evidence], exit_code=code)


@scenario("R04")
def scenario_r04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R04")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R04", "correct.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R04 fact old value", timeout=40)
    relative = out.strip().split(": ", 1)[1] if "Saved to memory: " in out else ""
    code2, out2, err2 = _memory_cli(
        ctx, base, repo, config, env, "memory", "correct", relative,
        "--fact", "R04 fact old value", "--new", "R04 fact new value", "--json", timeout=40,
    ) if relative else (1, "", "no note path")
    evidence.write_text(f"remember exit={code}\n{out}\n{err}\ncorrect exit={code2}\n{out2}\n{err2}", encoding="utf-8")
    path = base / "home" / "mindspace" / "vault" / relative if relative else None
    content = path.read_text(encoding="utf-8") if path and path.is_file() else ""
    ok = code == 0 and code2 == 0 and "R04 fact new value" in content and "R04 fact old value" not in content
    return scenario_result("R04", ok, f"corrected={'R04 fact new value' in content}", [evidence], exit_code=code2)


@scenario("R05")
def scenario_r05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R05")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R05", "forget.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R05 fact to forget", timeout=40)
    relative = out.strip().split(": ", 1)[1] if "Saved to memory: " in out else ""
    code_show, out_show, err_show = _memory_cli(
        ctx, base, repo, config, env, "memory", "show", relative, "--json", timeout=40
    ) if relative else (1, "{}", "")
    content_hash = ""
    try:
        content_hash = json.loads(out_show).get("content_hash", "")
    except ValueError:
        pass
    code2, out2, err2 = _memory_cli(
        ctx, base, repo, config, env, "memory", "forget", relative, "--hash", content_hash, timeout=40
    ) if relative and content_hash else (1, "", "missing hash")
    evidence.write_text(f"remember={code}\nshow={code_show}\nforget exit={code2}\n{out2}\n{err2}", encoding="utf-8")
    code_list, out_list, _ = _memory_cli(ctx, base, repo, config, env, "memory", "list", "--json", timeout=40)
    gone = relative not in out_list if relative else False
    ok = code == 0 and code2 == 0 and gone
    return scenario_result("R05", ok, f"forgotten={gone}", [evidence], exit_code=code2)


@scenario("R06")
def scenario_r06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R06")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R06", "search.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R06 recall marker zeta", timeout=40)
    code2, out2, err2 = _memory_cli(ctx, base, repo, config, env, "memory", "search", "zeta", "--json", timeout=40)
    evidence.write_text(f"remember={code}\nsearch exit={code2}\n{out2}\n{err2}", encoding="utf-8")
    ok = code == 0 and code2 == 0 and "R06 recall marker zeta" in out2
    return scenario_result("R06", ok, f"recall_hit={'R06 recall marker zeta' in out2}", [evidence], exit_code=code2)


@scenario("R07")
def scenario_r07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R07")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R07", "external-edit.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R07 initial fact", timeout=40)
    relative = out.strip().split(": ", 1)[1] if "Saved to memory: " in out else ""
    path = base / "home" / "mindspace" / "vault" / relative if relative else None
    if path and path.is_file():
        path.write_text(path.read_text(encoding="utf-8") + "\nR07 external appended fact\n", encoding="utf-8")
    code2, out2, err2 = _memory_cli(ctx, base, repo, config, env, "mindspace", "reconcile", "--json", timeout=60)
    code3, out3, err3 = _memory_cli(ctx, base, repo, config, env, "memory", "search", "external appended", "--json", timeout=40)
    evidence.write_text(f"remember={code}\nreconcile={code2}\n{out2}\n{err2}\nsearch={code3}\n{out3}\n{err3}", encoding="utf-8")
    ok = code == 0 and code2 == 0 and code3 == 0 and "R07 external appended fact" in out3
    return scenario_result("R07", ok, f"external_edit_reconciled={'R07 external appended fact' in out3}", [evidence], exit_code=code2)


@scenario("R08")
def scenario_r08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R08")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R08", "external-move-delete.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R08 move and delete fact", timeout=40)
    relative = out.strip().split(": ", 1)[1] if "Saved to memory: " in out else ""
    path = base / "home" / "mindspace" / "vault" / relative if relative else None
    moved = ""
    if path and path.is_file():
        target = path.with_name("R08-renamed-externally.md")
        path.replace(target)
        moved = str(target.relative_to(base / "home" / "mindspace" / "vault")).replace("\\", "/")
    code2, out2, err2 = _memory_cli(ctx, base, repo, config, env, "mindspace", "reconcile", "--json", timeout=60)
    code3, out3, err3 = _memory_cli(ctx, base, repo, config, env, "memory", "list", "--json", timeout=40)
    moved_seen = bool(moved) and moved in out3
    target = base / "home" / "mindspace" / "vault" / moved if moved else None
    if target and target.is_file():
        target.unlink()
    code4, out4, err4 = _memory_cli(ctx, base, repo, config, env, "mindspace", "reconcile", "--json", timeout=60)
    code5, out5, err5 = _memory_cli(ctx, base, repo, config, env, "memory", "list", "--json", timeout=40)
    deleted_seen = False
    try:
        entries = json.loads(out5)
        deleted_seen = any(entry.get("path") == moved and entry.get("state") == "deleted" for entry in entries)
    except ValueError:
        deleted_seen = False
    evidence.write_text(
        f"remember={code}\nmoved={moved}\nreconcile1={code2}\nreconcile2={code4}\nlist_after_delete={out5}\n{err4}",
        encoding="utf-8",
    )
    ok = code == 0 and code2 == 0 and code4 == 0 and moved_seen and deleted_seen
    return scenario_result("R08", ok, f"external_move_tracked={moved_seen} external_delete_removed={deleted_seen}", [evidence], exit_code=code4)


@scenario("R09")
def scenario_r09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R09")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R09", "reindex.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R09 reindex fact", timeout=40)
    code2, out2, err2 = _memory_cli(ctx, base, repo, config, env, "memory", "reindex", "--json", timeout=60)
    evidence.write_text(f"remember={code}\nreindex exit={code2}\n{out2}\n{err2}", encoding="utf-8")
    ok = code == 0 and code2 == 0 and '"' in out2
    return scenario_result("R09", ok, f"reindex_exit={code2}", [evidence], exit_code=code2)


@scenario("R10")
def scenario_r10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("R10")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("R10", "sqlite-recovery.txt")
    code, out, err = _memory_cli(ctx, base, repo, config, env, "memory", "remember", "R10 sqlite recovery fact", timeout=40)
    vault = base / "home" / "mindspace" / "vault"
    state = base / "home" / "mindspace" / "state"
    removed = []
    for name in ("state.sqlite", "index.sqlite", "state.sqlite-wal", "index.sqlite-wal", "state.sqlite-shm", "index.sqlite-shm"):
        path = state / name
        if path.exists():
            path.unlink()
            removed.append(name)
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
            "mindspace", "recover", "--vault", str(vault), "--state", str(state), "--json"]
    code2, out2, err2 = ctx.run(args, cwd=base, env=env, timeout=60)
    code3, out3, err3 = _memory_cli(ctx, base, repo, config, env, "memory", "list", "--json", timeout=40)
    evidence.write_text(f"remember={code}\nremoved={removed}\nrecover exit={code2}\n{out2}\n{err2}\nlist={out3}", encoding="utf-8")
    ok = code == 0 and code2 == 0 and "R10 sqlite recovery fact" in out3
    return scenario_result("R10", ok, f"removed={removed} recovered_note={'R10 sqlite recovery fact' in out3}", [evidence], exit_code=code2)


# ── L: Skills ────────────────────────────────────────────────────────────────

SKILL_MD = """---
name: demo-skill
description: Qualification demo skill for Windows
---
# Demo Skill

Use this skill in the Windows qualification matrix.
"""


def prepare_skill_project(ctx: Context, base: Path, repo_name: str = "repo") -> tuple[Path, Path, dict[str, str]]:
    repo, config, env = prepare_mock_project(ctx, base, repo_name)
    skill_dir = repo / ".leveler" / "skills" / "demo-skill"
    (skill_dir / "references").mkdir(parents=True, exist_ok=True)
    (skill_dir / "SKILL.md").write_text(SKILL_MD, encoding="utf-8")
    (skill_dir / "references" / "guide.md").write_text("reference guide\n", encoding="utf-8")
    return repo, config, env


@scenario("L01")
def scenario_l01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("L01")
    repo, config, env = prepare_skill_project(ctx, base)
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "skills", "list", "--json"]
    return cli_scenario(
        ctx, "L01", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code == 0 and "demo-skill" in out,
            f"exit={code} demo_skill_listed={'demo-skill' in out}",
        ),
    )


@scenario("L02")
def scenario_l02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("L02")
    repo, config, env = prepare_skill_project(ctx, base)
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "skills", "show", "demo-skill"]
    return cli_scenario(
        ctx, "L02", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code == 0 and "Demo Skill" in out,
            f"exit={code} skill_body_loaded={'Demo Skill' in out}",
        ),
    )


@scenario("L03")
def scenario_l03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("L03")
    repo, config, env = prepare_skill_project(ctx, base)
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "skills", "show", "demo-skill", "--json"]
    return cli_scenario(
        ctx, "L03", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code == 0 and "guide.md" in out,
            f"exit={code} resource_listed={'guide.md' in out}",
        ),
    )


@scenario("L04")
def scenario_l04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("L04")
    repo, config, env = prepare_skill_project(ctx, base, "中文 技能项目")
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "skills", "list", "--json"]
    return cli_scenario(
        ctx, "L04", args, base=base, env=env, cwd=base,
        expect=lambda code, out, err: (
            code == 0 and "demo-skill" in out,
            f"exit={code} unicode_project_skill={'demo-skill' in out}",
        ),
    )


@scenario("L05")
def scenario_l05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "L05", "leveler-tools",
        "mcp::tests::windows_cmd_wrapper_mcp_server_dispatches_tool_and_preserves_arguments",
        cargo_scope=["--lib"],
    )


@scenario("L06")
def scenario_l06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "L06", "leveler-tools",
        "mcp::tests::windows_pathext_resolves_a_bare_cmd_command_from_the_snapshot_path",
        cargo_scope=["--lib"],
    )


@scenario("L07")
def scenario_l07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("L07", NOT_RUN, "MCP Streamable HTTP Windows runner scenario not yet implemented")


@scenario("L08")
def scenario_l08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("L08", NOT_RUN, "MCP disconnect/reconnect Windows runner scenario not yet implemented")


@scenario("L09")
def scenario_l09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return cargo_test_scenario(
        ctx, "L09", "leveler-tools",
        "mcp::tests::windows_cmd_wrapper_mcp_server_dispatches_tool_and_preserves_arguments",
        cargo_scope=["--lib"],
    )


@scenario("L10")
def scenario_l10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("L10", NOT_RUN, "MCP child process-tree cleanup verification pending")


# ── S: Browser, Computer Use and Native Actions ─────────────────────────────

@scenario("S01")
def scenario_s01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("S01")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("S01", "browser-list.json")
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"), "browser", "list", "--json"]
    code, out, err = ctx.run(args, cwd=base, env=env, timeout=40, evidence_path=evidence)
    try:
        data = json.loads(out)
        discovered = data.get("discovered", [])
        edge = next((item for item in discovered if item.get("product") == "edge"), None)
        ok = code == 0 and edge is not None and edge.get("available") is True
        detail = f"edge_discovered={edge is not None} auto_eligible={edge.get('auto_eligible') if edge else None} signature={edge.get('signature') if edge else None}"
    except ValueError as error:
        ok, detail = False, f"invalid JSON: {error}"
    return scenario_result("S01", ok, detail, [evidence], exit_code=code)


@scenario("S02")
def scenario_s02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("S02")
    repo, config, env = prepare_mock_project(ctx, base)
    evidence = ctx.evidence_file("S02", "browser-test.json")
    args = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
            "browser", "test", "edge", "--json"]
    code, out, err = ctx.run(args, cwd=base, env=env, timeout=90, evidence_path=evidence)
    lower = (out + err).lower()
    ok = code == 0 and ("verified" in lower or "launch_verified" in lower or '"state": "verified"' in out)
    return scenario_result("S02", ok, f"browser_test_exit={code}", [evidence], exit_code=code)


@scenario("S03")
def scenario_s03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("S03", NOT_RUN, "Browser click/input Windows scenario not yet implemented in runner")


@scenario("S04")
def scenario_s04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("S04", NOT_RUN, "Browser screenshot Windows scenario not yet implemented in runner")


@scenario("S05")
def scenario_s05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("S05", NOT_RUN, "Browser file interaction Windows scenario not yet implemented in runner")


@scenario("S06")
def scenario_s06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("S06", NOT_RUN, "Computer Use screenshot requires an isolated synthetic desktop; not captured to avoid real screen data")


@scenario("S07")
def scenario_s07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("S07", NOT_RUN, "Computer Use coordinate mapping Windows scenario not yet implemented in runner")


@scenario("S08")
def scenario_s08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("S08", NOT_RUN, "synthetic window click scenario not yet implemented in runner")


@scenario("S09")
def scenario_s09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("S09")
    env = ctx.isolated_env(base)
    evidence = ctx.evidence_file("S09", "native-capabilities.json")
    args = ["native", "capabilities", "--json"]
    code, out, err = ctx.run(args, cwd=base, env=env, timeout=30, evidence_path=evidence)
    try:
        data = json.loads(out)
        tools = data.get("system_tools", [])
        powershell = next((tool for tool in tools if tool.get("id") == "powershell"), None)
        ok = code == 0 and data.get("platform") == "windows" and powershell is not None and powershell.get("installed") is True
        detail = f"platform={data.get('platform')} powershell_installed={powershell.get('installed') if powershell else None}"
    except ValueError as error:
        ok, detail = False, f"invalid JSON: {error}"
    return scenario_result("S09", ok, detail, [evidence], exit_code=code)


@scenario("S10")
def scenario_s10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("S10")
    env = ctx.isolated_env(base)
    evidence = ctx.evidence_file("S10", "native-capabilities-negative.json")
    args = ["native", "capabilities", "--json"]
    code, out, err = ctx.run(args, cwd=base, env=env, timeout=30, evidence_path=evidence)
    try:
        data = json.loads(out)
        capabilities = data.get("capabilities", [])
        mail = next((item for item in capabilities if item.get("id") == "mail"), None)
        ok = (
            code == 0 and mail is not None
            and mail.get("state") == "unsupported"
            and bool(mail.get("reason"))
        )
        detail = f"mail_state={mail.get('state') if mail else None} reason_present={bool(mail.get('reason')) if mail else None}"
    except ValueError as error:
        ok, detail = False, f"invalid JSON: {error}"
    return scenario_result("S10", ok, detail, [evidence], exit_code=code)


# ── Server Mode helpers and scenarios ────────────────────────────────────────

def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


SERVER_TOKEN = "q" * 40


def _start_server(ctx: Context, scenario_id: str) -> dict:
    base = ctx.new_dir(scenario_id)
    repo, config, env = prepare_mock_project(ctx, base)
    secrets = base / "home" / "secrets"
    secrets.mkdir(parents=True, exist_ok=True)
    token_file = secrets / "tokens.json"
    token_file.write_text(json.dumps({"tokens": [{"name": "qual", "scopes": ["read", "write", "admin"], "token": SERVER_TOKEN}]}), encoding="utf-8")
    port = _free_port()
    ready = base / "server-ready.json"
    log = ctx.evidence_file(scenario_id, "server.log")
    args = [
        "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
        "server", "--listen", f"127.0.0.1:{port}", "--token-file", str(token_file),
        "--ready-file", str(ready), "--shutdown-grace-secs", "2",
    ]
    proc, handle = start_process(ctx, args, cwd=base, env=env, log_path=log)
    if not wait_for_path(ready, 25):
        stop_process(proc, handle)
        raise RuntimeError(f"server did not become ready (exit={proc.poll()})")
    return {
        "base": base, "repo": repo, "config": config, "env": env, "port": port,
        "proc": proc, "handle": handle, "log": log, "ready": ready,
    }


def _server_request(server: dict, method: str, path: str, body: Optional[dict] = None, *, key: Optional[str] = None, timeout: float = 30):
    headers = {"Authorization": f"Bearer {SERVER_TOKEN}"}
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if key:
        headers["Idempotency-Key"] = key
    request = urllib.request.Request(f"http://127.0.0.1:{server['port']}{path}", data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.status, response.read().decode("utf-8", "replace"), dict(response.headers)
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode("utf-8", "replace"), dict(error.headers)


@scenario("A05")
def scenario_a05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    server = _start_server(ctx, "A05")
    try:
        code, body, _headers = _server_request(server, "GET", "/healthz")
        ok = code == 200 and "ok" in body
        return scenario_result("A05", ok, f"server_healthz={code} {body[:80]}", [server["log"]], exit_code=code)
    finally:
        stop_process(server["proc"], server["handle"])


@scenario("N08")
def scenario_n08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    server = _start_server(ctx, "N08")
    evidence = ctx.evidence_file("N08", "server-session.json")
    try:
        code, body, _ = _server_request(
            server, "POST", "/v1/sessions",
            {"goal": "Server Mode Windows session", "model": "mock/m", "collaboration": "chat"},
            key="n08-create-session",
        )
        evidence.write_text(f"create exit={code}\n{body}\n", encoding="utf-8")
        session_id = None
        try:
            payload = json.loads(body)
            session_id = (payload.get("session") or {}).get("id") or payload.get("session_id")
        except ValueError:
            pass
        if not session_id:
            return scenario_result("N08", False, f"no session id (status={code})", [evidence], exit_code=code)
        get_code, get_body, _ = _server_request(server, "GET", f"/v1/sessions/{session_id}")
        ok = code in (200, 201) and get_code == 200 and session_id in get_body
        return scenario_result("N08", ok, f"created={code} fetched={get_code} session={session_id}", [evidence], exit_code=get_code)
    finally:
        stop_process(server["proc"], server["handle"])


@scenario("N09")
def scenario_n09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    server = _start_server(ctx, "N09")
    evidence = ctx.evidence_file("N09", "server-events.txt")
    try:
        code, body, _ = _server_request(server, "POST", "/v1/sessions", {"goal": "events"}, key="n09-create")
        payload = json.loads(body) if body.strip().startswith("{") else {}
        session_id = (payload.get("session") or {}).get("id") or payload.get("session_id")
        if not session_id:
            return scenario_result("N09", False, f"session create failed ({code})", [evidence])
        msg_code, msg_body, _ = _server_request(
            server, "POST", f"/v1/sessions/{session_id}/messages", {"content": "hello events"}, key="n09-msg"
        )
        # SSE endpoint should at least answer with event-stream or a deterministic JSON error.
        import http.client
        conn = http.client.HTTPConnection("127.0.0.1", server["port"], timeout=10)
        conn.request("GET", f"/v1/sessions/{session_id}/events", headers={"Authorization": f"Bearer {SERVER_TOKEN}"})
        response = conn.getresponse()
        content_type = response.getheader("Content-Type", "")
        first = response.read(256).decode("utf-8", "replace") if response.status == 200 else ""
        conn.close()
        evidence.write_text(
            f"create={code}\nmessage={msg_code}\n{msg_body}\nsse_status={response.status} content_type={content_type}\n{first}",
            encoding="utf-8",
        )
        ok = msg_code in (200, 202) and response.status == 200 and "text/event-stream" in content_type
        return scenario_result("N09", ok, f"message={msg_code} sse_status={response.status} type={content_type}", [evidence], exit_code=msg_code)
    finally:
        stop_process(server["proc"], server["handle"])


@scenario("N10")
def scenario_n10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N10")
    repo, config, env = prepare_mock_project(ctx, base)
    secrets = base / "home" / "secrets"
    secrets.mkdir(parents=True, exist_ok=True)
    token_file = secrets / "tokens.json"
    token_file.write_text(json.dumps({"tokens": [{"name": "qual", "scopes": ["read", "write", "admin"], "token": SERVER_TOKEN}]}), encoding="utf-8")
    port = _free_port()
    ready = base / "server-ready.json"
    log = ctx.evidence_file("N10", "server.log")
    args = [
        "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
        "server", "--listen", f"127.0.0.1:{port}", "--token-file", str(token_file),
        "--ready-file", str(ready), "--shutdown-grace-secs", "2",
    ]
    # This runner may inherit CTRL_C disabled from a non-interactive parent
    # process group; re-enable the default console disposition so the real
    # server process inherits it and receives the console control event.
    ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)
    proc, handle = start_process(ctx, args, cwd=base, env=env, log_path=log, new_process_group=False)
    try:
        if not wait_for_path(ready, 25):
            return scenario_result("N10", False, f"server not ready (exit={proc.poll()})", [log])
        time.sleep(0.5)
        helper = subprocess.run(
            [
                sys.executable, "-c",
                "import ctypes,sys,time; k=ctypes.windll.kernel32; "
                "k.FreeConsole(); ok=k.AttachConsole(int(sys.argv[1])); "
                "assert ok, 'AttachConsole failed'; "
                "k.SetConsoleCtrlHandler(None, True); "
                "sent=k.GenerateConsoleCtrlEvent(0, 0); "
                "print('sent', sent); time.sleep(0.3); k.FreeConsole()",
                str(proc.pid),
            ],
            capture_output=True, text=True, timeout=15,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        try:
            exit_code = proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            exit_code = None
        ok = exit_code == 0
        detail = f"ctrl_c_rc={helper.returncode} helper={helper.stdout.strip()!r} exit={exit_code}"
        return scenario_result("N10", ok, detail, [log], exit_code=exit_code)
    finally:
        stop_process(proc, handle)




# ── Windows console / TUI harness helpers ───────────────────────────────────

CONSOLE_HARNESS = Path(r"C:\qlab\win11-full-20261118\tools\ConsoleHarness.exe")


def _win_arg(value: str) -> str:
    if value == "":
        return '""'
    if not any(ch in value for ch in ' \t"'):
        return value
    out = ['"']
    backslashes = 0
    for ch in value:
        if ch == "\\":
            backslashes += 1
        elif ch == '"':
            out.append("\\" * (backslashes * 2 + 1) + '"')
            backslashes = 0
        else:
            out.append("\\" * backslashes + ch)
            backslashes = 0
    out.append("\\" * (backslashes * 2) + '"')
    return "".join(out)


def _kill_processes_matching(marker: str) -> None:
    if not marker:
        return
    escaped = marker.replace("'", "''")
    script = (
        f"$m='{escaped}'; "
        "Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('leveler.exe','leveler-confine.exe','leveler-computer-use.exe','electron.exe') -and $_.CommandLine -and $_.CommandLine.Contains($m) } | ForEach-Object { [Console]::Out.WriteLine($_.ProcessId) }"
    )
    try:
        completed = subprocess.run(
            ["powershell", "-NoProfile", "-Command", script],
            capture_output=True, text=True, timeout=20,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
    except Exception:
        return
    for line in completed.stdout.splitlines():
        line = line.strip()
        if line.isdigit():
            subprocess.run(
                ["taskkill", "/F", "/T", "/PID", line],
                capture_output=True, timeout=15,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )


def run_console_harness(
    ctx: Context,
    scenario_id: str,
    *,
    base: Path,
    env: dict[str, str],
    child_args: list[str],
    script_lines: list[str],
    cols: int = 120,
    rows: int = 30,
    subdir: str = "harness",
    timeout: float = 75,
) -> dict:
    out_dir = ctx.evidence_file(scenario_id, subdir)
    shutil.rmtree(out_dir, ignore_errors=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    script_path = base / f"{scenario_id}-{subdir}.script"
    script_path.write_text("\n".join(script_lines) + "\n", encoding="utf-8")
    command = [
        sys.executable, str(ROOT / "scripts" / "windows_console_harness.py"),
        "--exe", str(ctx.binary),
        "--args", " ".join(_win_arg(arg) for arg in child_args),
        "--script", str(script_path),
        "--out", str(out_dir),
        "--cwd", str(base),
        "--cols", str(cols),
        "--rows", str(rows),
    ]
    try:
        completed = subprocess.run(
            command, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace",
            timeout=timeout, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        rc, stdout, stderr = completed.returncode, completed.stdout, completed.stderr
    except subprocess.TimeoutExpired as error:
        rc = 124
        stdout = (error.stdout or b"").decode("utf-8", "replace") if isinstance(error.stdout, bytes) else (error.stdout or "")
        stderr = (error.stderr or b"").decode("utf-8", "replace") if isinstance(error.stderr, bytes) else (error.stderr or "")
    exit_code = None
    exit_file = out_dir / "exit-code.txt"
    if exit_file.is_file():
        try:
            exit_code = int(exit_file.read_text(encoding="utf-8", errors="replace").strip())
        except ValueError:
            exit_code = None
    def read(name: str) -> str:
        path = out_dir / name
        return path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""
    return {
        "rc": rc,
        "exit_code": exit_code,
        "stdout": stdout,
        "stderr": stderr,
        "out_dir": out_dir,
        "final": read("final-screen.txt"),
        "errors": read("harness-errors.log"),
        "snap": lambda name: read(f"snap-{name}.txt"),
    }


def _ensure_home_config(env: dict[str, str]) -> None:
    home = Path(env["LEVELER_HOME"])
    home.mkdir(parents=True, exist_ok=True)
    (home / "tmp").mkdir(parents=True, exist_ok=True)
    config = home / "config.toml"
    if not config.exists():
        config.write_text(
            """default_model = "mock/m"

[update]
auto_update = false
""",
            encoding="utf-8",
        )


def _tui_args(repo: Path, config: Path, base: Path, *extra: str) -> list[str]:
    return [
        "--repo", str(repo),
        "--config-dir", str(config),
        "--home", str(base / "home"),
        "tui", "--in-process", "--auto-approve", "--model", "mock/m",
        *extra,
    ]


def _tui_exit_lines() -> list[str]:
    return ["sleep 250", "key ctrl-c", "sleep 350", "key ctrl-c"]


@scenario("A02")
def scenario_a02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("A02")
    repo, config, env = prepare_mock_project(ctx, base)
    _ensure_home_config(env)
    result = run_console_harness(
        ctx, "A02", base=base, env=env, child_args=_tui_args(repo, config, base),
        script_lines=["waitfor CodeLeveler 25000", "sleep 600", "snap start", *_tui_exit_lines()],
    )
    ok = (
        result["rc"] == 0 and result["exit_code"] == 0
        and "CodeLeveler" in result["snap"]("start")
        and not result["errors"]
    )
    detail = f"harness_rc={result['rc']} tui_exit={result['exit_code']} screen_codeleveler={'CodeLeveler' in result['snap']('start')}"
    return scenario_result("A02", ok, detail, [result["out_dir"] / "snap-start.txt", result["out_dir"] / "final-screen.txt"], exit_code=result["exit_code"])


@scenario("N01")
def scenario_n01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N01")
    repo, config, env = prepare_mock_project(ctx, base)
    _ensure_home_config(env)
    result = run_console_harness(
        ctx, "N01", base=base, env=env, child_args=_tui_args(repo, config, base),
        script_lines=["waitfor CodeLeveler 25000", "sleep 500", "snap start", *_tui_exit_lines()],
        cols=80, rows=24,
    )
    start = result["snap"]("start")
    ok = (
        result["rc"] == 0 and result["exit_code"] == 0
        and "size=80x24" in start and "CodeLeveler" in start and not result["errors"]
    )
    detail = f"tui_exit={result['exit_code']} size_80x24={'size=80x24' in start} width_lines={len(start.splitlines())}"
    return scenario_result("N01", ok, detail, [result["out_dir"] / "snap-start.txt", result["out_dir"] / "final-screen.txt"], exit_code=result["exit_code"])


@scenario("N02")
def scenario_n02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N02")
    repo, config, env = prepare_mock_project(ctx, base)
    _ensure_home_config(env)
    result = run_console_harness(
        ctx, "N02", base=base, env=env, child_args=_tui_args(repo, config, base),
        script_lines=["waitfor CodeLeveler 25000", "sleep 500", "snap start", *_tui_exit_lines()],
        cols=160, rows=48,
    )
    start = result["snap"]("start")
    ok = (
        result["rc"] == 0 and result["exit_code"] == 0
        and "size=160x48" in start and "CodeLeveler" in start and not result["errors"]
    )
    detail = f"tui_exit={result['exit_code']} size_160x48={'size=160x48' in start}"
    return scenario_result("N02", ok, detail, [result["out_dir"] / "snap-start.txt", result["out_dir"] / "final-screen.txt"], exit_code=result["exit_code"])


@scenario("N03")
def scenario_n03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N03")
    repo, config, env = prepare_mock_project(ctx, base, "中文 项目")
    _ensure_home_config(env)
    mock = ctx._mock
    assert mock is not None
    mock.reset(lambda request, provider: [{"role": "assistant", "content": "中文回复成功"}])
    result = run_console_harness(
        ctx, "N03", base=base, env=env, child_args=_tui_args(repo, config, base),
        script_lines=[
            "waitfor CodeLeveler 25000", "sleep 500", "snap start",
            "send 你好，Windows", "sleep 250", "key enter",
            "waitfor 中文回复成功 30000", "sleep 400", "snap reply",
            *_tui_exit_lines(),
        ],
    )
    reply = result["snap"]("reply")
    ok = (
        result["rc"] == 0 and result["exit_code"] == 0
        and "中文回复成功" in reply and "你好" in reply and not result["errors"]
    )
    detail = f"tui_exit={result['exit_code']} chinese_reply={'中文回复成功' in reply} chinese_input={'你好' in reply}"
    return scenario_result("N03", ok, detail, [result["out_dir"] / "snap-reply.txt", result["out_dir"] / "final-screen.txt"], exit_code=result["exit_code"])


@scenario("N04")
def scenario_n04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N04")
    repo, config, env = prepare_mock_project(ctx, base)
    _ensure_home_config(env)
    mock = ctx._mock
    assert mock is not None
    mock.reset(lambda request, provider: [{"role": "assistant", "content": "TUI_REPLY_OK"}])
    result = run_console_harness(
        ctx, "N04", base=base, env=env, child_args=_tui_args(repo, config, base),
        script_lines=[
            "waitfor CodeLeveler 25000", "sleep 500",
            "send hello from console", "sleep 250", "key enter",
            "waitfor TUI_REPLY_OK 30000", "sleep 400", "snap reply",
            *_tui_exit_lines(),
        ],
    )
    reply = result["snap"]("reply")
    ok = (
        result["rc"] == 0 and result["exit_code"] == 0
        and "TUI_REPLY_OK" in reply and "hello from console" in reply
        and len(mock.requests) >= 1 and not result["errors"]
    )
    detail = f"tui_exit={result['exit_code']} reply_rendered={'TUI_REPLY_OK' in reply} provider_requests={len(mock.requests)}"
    return scenario_result("N04", ok, detail, [result["out_dir"] / "snap-reply.txt", result["out_dir"] / "final-screen.txt"], exit_code=result["exit_code"])




# ── Desktop real-Electron qualification helpers ─────────────────────────────

NODE_EXE = Path(os.environ.get("LEVELER_NODE_EXE") or shutil.which("node") or r"C:\qlab\tools\node-v24.22.3-win-x64\node.exe")
DESKTOP_DIR = ROOT / "products" / "codeleveler" / "desktop"


def _desktop_env(ctx: Context, base: Path) -> dict[str, str]:
    env = ctx.isolated_env(base)
    home = base / "home"
    for name in ("Documents", "Desktop", "Downloads", "Pictures"):
        (home / name).mkdir(parents=True, exist_ok=True)
    (home / "config.toml").write_text(
        'default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\n'
        'base_url="http://127.0.0.1:9"\napi_key="test-only"\n[models.m]\n'
        'provider="fixture"\nmodel_id="fixture"\ncontext_window=131072\n',
        encoding="utf-8",
    )
    env["LEVELER_BINARY"] = str(ctx.binary)
    env["PATH"] = str(NODE_EXE.parent) + os.pathsep + env.get("PATH", "")
    env.pop("ELECTRON_RUN_AS_NODE", None)
    for key in list(env):
        if key.startswith("LEVELER_ACCEPTANCE"):
            env.pop(key)
    return env


def run_desktop_node(
    ctx: Context,
    scenario_id: str,
    script_name: str,
    *,
    check: Optional[str] = None,
    subdir: str = "desktop",
    timeout: float = 180,
) -> tuple[int, Path, Path, str]:
    base = ctx.new_dir(scenario_id)
    env = _desktop_env(ctx, base)
    out_dir = ctx.evidence_file(scenario_id, subdir)
    shutil.rmtree(out_dir, ignore_errors=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    env["LEVELER_ACCEPTANCE_OUTPUT"] = str(out_dir)
    command = [str(NODE_EXE), str(DESKTOP_DIR / "scripts" / script_name)]
    if check:
        command.append(f"--check={check}")
    log_path = ctx.evidence_file(scenario_id, "desktop-run.log")
    try:
        completed = subprocess.run(
            command, cwd=str(DESKTOP_DIR), env=env,
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=timeout,
        )
        rc, stdout, stderr = completed.returncode, completed.stdout, completed.stderr
    except subprocess.TimeoutExpired as error:
        rc = 124
        stdout = (error.stdout or b"").decode("utf-8", "replace") if isinstance(error.stdout, bytes) else (error.stdout or "")
        stderr = (error.stderr or b"").decode("utf-8", "replace") if isinstance(error.stderr, bytes) else (error.stderr or "")
    finally:
        _kill_processes_matching(str(base))
    log_path.write_text(
        "$ " + " ".join(command) + f"\nexit_code: {rc}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        encoding="utf-8",
    )
    return rc, out_dir, log_path, stderr


def _desktop_json_result(
    scenario_id: str,
    rc: int,
    out_dir: Path,
    log_path: Path,
    evidence_name: str,
    check,
    label: str,
) -> ScenarioResult:
    path = out_dir / evidence_name
    if not path.is_file():
        return scenario_result(scenario_id, False, f"{label} rc={rc} missing {evidence_name}", [log_path], exit_code=rc)
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except ValueError as error:
        return scenario_result(scenario_id, False, f"{label} invalid JSON: {error}", [log_path, path], exit_code=rc)
    ok, detail = check(data)
    return scenario_result(scenario_id, rc == 0 and ok, f"{label} rc={rc} {detail}", [path, log_path], exit_code=rc)


def _desktop_platform_scenario(ctx: Context, cfg: RunnerConfig, scenario_id: str, check: str, label: str) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(
        ctx, scenario_id, "windows-desktop-platform.mjs", check=check, timeout=90,
    )
    def verify(data: dict):
        passed = bool(data.get("passed"))
        errors = data.get("page_errors") or []
        return passed and not errors, f"passed={passed} errors={len(errors)} check={check}"
    return _desktop_json_result(scenario_id, rc, out_dir, log_path, f"platform-{check}.json", verify, label)


@scenario("A03")
def scenario_a03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(ctx, "A03", "product.mjs", timeout=180)
    def verify(data: dict):
        ok = (
            bool(data.get("passed"))
            and not data.get("page_errors")
            and bool(data.get("close_exited"))
            and bool(data.get("history_reopened"))
        )
        return ok, f"passed={data.get('passed')} close_exited={data.get('close_exited')} history_reopened={data.get('history_reopened')}"
    return _desktop_json_result("A03", rc, out_dir, log_path, "product-evidence.json", verify, "real Electron Desktop")


@scenario("M01")
def scenario_m01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _desktop_platform_scenario(ctx, cfg, "M01", "window", "Electron BrowserWindow")


@scenario("M02")
def scenario_m02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _desktop_platform_scenario(ctx, cfg, "M02", "menu", "native application menu")


@scenario("M03")
def scenario_m03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _desktop_platform_scenario(ctx, cfg, "M03", "shortcut", "keyboard shortcuts")


@scenario("M04")
def scenario_m04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _desktop_platform_scenario(ctx, cfg, "M04", "choose-folder", "workspace folder chooser (dialog stub)")


@scenario("M05")
def scenario_m05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "M05", NOT_RUN,
        "native Explorer OLE file drag requires interactive desktop automation; not driven in this headless qualification run",
    )


@scenario("M06")
def scenario_m06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(
        ctx, "M06", "windows-desktop-platform.mjs", check="open-in-app", timeout=90,
    )
    def verify(data: dict):
        checks = {
            "passed": bool(data.get("passed")),
            "default_open_ok": bool(data.get("default_open_ok")),
            "explorer_catalog_present": bool(data.get("explorer_catalog_present")),
        }
        ok = checks["passed"] and checks["default_open_ok"]
        return ok, " ".join(f"{k}={v}" for k, v in checks.items()) + " native_shell_stub=true"
    return _desktop_json_result("M06", rc, out_dir, log_path, "platform-open-in-app.json", verify, "open file via default app")


@scenario("M07")
def scenario_m07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(
        ctx, "M07", "windows-desktop-platform.mjs", check="open-in-app", timeout=90,
    )
    def verify(data: dict):
        checks = {
            "passed": bool(data.get("passed")),
            "reveal_ok": bool(data.get("reveal_ok")),
            "directory_open_ok": bool(data.get("directory_open_ok")),
            "explorer_catalog_present": bool(data.get("explorer_catalog_present")),
        }
        ok = checks["passed"] and checks["reveal_ok"] and checks["directory_open_ok"] and checks["explorer_catalog_present"]
        return ok, " ".join(f"{k}={v}" for k, v in checks.items()) + " native_shell_stub=true"
    return _desktop_json_result("M07", rc, out_dir, log_path, "platform-open-in-app.json", verify, "Explorer reveal/open")


@scenario("M08")
def scenario_m08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(ctx, "M08", "multi-desktop.mjs", timeout=180)
    def verify(data: dict):
        steps = data.get("steps") or {}
        identities = steps.get("identities") or {}
        a = identities.get("a") or {}
        b = identities.get("b") or {}
        same_runtime = bool(a) and a.get("runtime_id") == b.get("runtime_id") and a.get("pid") == b.get("pid")
        return bool(data.get("passed")) and same_runtime, f"passed={data.get('passed')} shared_runtime={same_runtime}"
    return _desktop_json_result("M08", rc, out_dir, log_path, "multi-desktop-evidence.json", verify, "two Desktop windows one Runtime")


@scenario("M09")
def scenario_m09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(
        ctx, "M09", "windows-desktop-platform.mjs", check="dpi", timeout=90,
    )
    def verify(data: dict):
        dpi = data.get("dpi") or {}
        ok = bool(data.get("passed")) and float(dpi.get("devicePixelRatio") or 0) >= 1.9
        return ok, f"dpr={dpi.get('devicePixelRatio')} overflow={dpi.get('scrollWidth', 0) > dpi.get('clientWidth', 0) + 1}"
    return _desktop_json_result("M09", rc, out_dir, log_path, "platform-dpi.json", verify, "forced 2x device scale")


@scenario("M10")
def scenario_m10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    rc, out_dir, log_path, _stderr = run_desktop_node(ctx, "M10", "product.mjs", timeout=180)
    def verify(data: dict):
        checks = {
            "passed": bool(data.get("passed")),
            "close_exited": bool(data.get("close_exited")),
            "history_reopened": bool(data.get("history_reopened")),
            "theme_persisted": bool(data.get("theme_persisted")),
        }
        return all(checks.values()), " ".join(f"{k}={v}" for k, v in checks.items())
    return _desktop_json_result("M10", rc, out_dir, log_path, "product-evidence.json", verify, "close window and restore history")




# ── Bot, Group, Worker, Automation and Schedule CLI scenarios ───────────────

def _bot_setup(ctx: Context, scenario_id: str, *, two_repos: bool = False) -> tuple[Path, Path, Optional[Path], Path, dict[str, str]]:
    base = ctx.new_dir(scenario_id)
    repo, config, env = prepare_mock_project(ctx, base)
    subprocess.run(["git", "init", "-q", str(repo)], check=False)
    repo2 = None
    if two_repos:
        repo2 = base / "repo2"
        repo2.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "init", "-q", str(repo2)], check=False)
    _ensure_home_config(env)
    env["LEVELER_DAEMON_IDLE_TIMEOUT_SECS"] = "25"
    return base, repo, repo2, config, env


def _bot_cli(
    ctx: Context,
    scenario_id: str,
    base: Path,
    env: dict[str, str],
    args: list[str],
    name: str,
    *,
    timeout: float = 35,
    cwd: Optional[Path] = None,
) -> tuple[int, str, str, object]:
    stdout_path = ctx.evidence_file(scenario_id, f"{name}.out")
    stderr_path = ctx.evidence_file(scenario_id, f"{name}.err")
    with stdout_path.open("wb") as out, stderr_path.open("wb") as err:
        proc = subprocess.Popen(
            [str(ctx.binary), *args], cwd=str(cwd or base), env=env,
            stdin=subprocess.DEVNULL, stdout=out, stderr=err,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        try:
            code = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            proc.kill()
            try:
                proc.wait(timeout=5)
            except Exception:
                pass
            code = 124
    out_text = stdout_path.read_text(encoding="utf-8", errors="replace")
    err_text = stderr_path.read_text(encoding="utf-8", errors="replace")
    parsed: object = None
    for candidate in (out_text, err_text):
        text = candidate.strip()
        if text.startswith("{") or text.startswith("["):
            try:
                parsed = json.loads(text)
                break
            except ValueError:
                continue
    return code, out_text, err_text, parsed


def _bot_ok(code: int, parsed: object) -> bool:
    return code == 0 and parsed is not None


def _bot_cli_args(repo: Path, config: Path, home: Path, *args: str) -> list[str]:
    return ["--repo", str(repo), "--config-dir", str(config), "--home", str(home), *args]


def _bot_with_cleanup(ctx: Context, scenario_id: str, body) -> ScenarioResult:
    base = ctx.new_dir(scenario_id)
    try:
        return body(base)
    finally:
        _kill_processes_matching(str(base))


@scenario("O01")
def scenario_o01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    def body(base: Path) -> ScenarioResult:
        repo, config, env = prepare_mock_project(ctx, base)
        _ensure_home_config(env)
        env["LEVELER_DAEMON_IDLE_TIMEOUT_SECS"] = "25"
        code, out, err, data = _bot_cli(
            ctx, "O01", base, env,
            _bot_cli_args(repo, config, base / "home", "bot", "create", "O01 Bot", "--no-project", "--model", "mock/m", "--json"),
            "bot-create",
        )
        ok = _bot_ok(code, data) and isinstance(data, dict) and data.get("id", "").startswith("bot_") and data.get("lifecycle") == "active"
        detail = f"exit={code} id={data.get('id') if isinstance(data, dict) else None} lifecycle={data.get('lifecycle') if isinstance(data, dict) else None}"
        return scenario_result("O01", ok, detail, [ctx.evidence_file("O01", "bot-create.out")], exit_code=code)
    return _bot_with_cleanup(ctx, "O01", body)


@scenario("O02")
def scenario_o02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "O02")
    try:
        code, out, err, data = _bot_cli(
            ctx, "O02", base, env,
            _bot_cli_args(repo, config, base / "home", "bot", "create", "O02 Projectless", "--no-project", "--model", "mock/m", "--json"),
            "bot-create",
        )
        workspace = (data.get("config") or {}).get("default_workspace") if isinstance(data, dict) else "missing"
        ok = _bot_ok(code, data) and workspace is None
        return scenario_result("O02", ok, f"exit={code} default_workspace={workspace}", [ctx.evidence_file("O02", "bot-create.out")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("O03")
def scenario_o03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "O03")
    try:
        code, out, err, data = _bot_cli(
            ctx, "O03", base, env,
            _bot_cli_args(repo, config, base / "home", "bot", "create", "O03 Default Model", "--no-project", "--json"),
            "bot-create",
        )
        model = (data.get("config") or {}).get("model") if isinstance(data, dict) else "missing"
        ok = _bot_ok(code, data) and model is None
        return scenario_result("O03", ok, f"exit={code} stored_model={model} follows_configured_default=mock/m", [ctx.evidence_file("O03", "bot-create.out")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("O04")
def scenario_o04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "O04", NOT_RUN,
        "Bot private chat is an interactive TUI session; not driven by the CLI runner (TUI transport verified in A02/N04; Desktop bot tests are separate)",
    )


@scenario("O05")
def scenario_o05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, repo2, config, env = _bot_setup(ctx, "O05", two_repos=True)
    assert repo2 is not None
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, b1 = _bot_cli(ctx, "O05", base, env, args + ["bot", "create", "O05 Repo One", "--workspace", str(repo), "--model", "mock/m", "--json"], "bot-one")
        c2, _, _, b2 = _bot_cli(ctx, "O05", base, env, args + ["bot", "create", "O05 Repo Two", "--workspace", str(repo2), "--model", "mock/m", "--json"], "bot-two")
        c3, _, _, listing = _bot_cli(ctx, "O05", base, env, args + ["bot", "list", "--json"], "bot-list")
        workspaces = {}
        if isinstance(listing, list):
            for item in listing:
                workspaces[item.get("id")] = (item.get("config") or {}).get("default_workspace")
        ok = (
            c1 == 0 and c2 == 0 and c3 == 0 and isinstance(b1, dict) and isinstance(b2, dict)
            and len(workspaces) == 2
            and workspaces.get(b1.get("id")) == str(repo)
            and workspaces.get(b2.get("id")) == str(repo2)
        )
        return scenario_result("O05", ok, f"bots={len(workspaces)} repo1={(workspaces.get(b1.get('id')) == str(repo)) if isinstance(b1, dict) else False} repo2={(workspaces.get(b2.get('id')) == str(repo2)) if isinstance(b2, dict) else False}", [ctx.evidence_file("O05", "bot-list.out")], exit_code=c3)
    finally:
        _kill_processes_matching(str(base))


@scenario("O06")
def scenario_o06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, repo2, config, env = _bot_setup(ctx, "O06", two_repos=True)
    assert repo2 is not None
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, bot = _bot_cli(ctx, "O06", base, env, args + ["bot", "create", "O06 Update", "--workspace", str(repo), "--model", "mock/m", "--json"], "create")
        bid = bot.get("id") if isinstance(bot, dict) else None
        version = bot.get("config_version") if isinstance(bot, dict) else None
        c2, _, _, updated = _bot_cli(ctx, "O06", base, env, args + ["bot", "update", str(bid), "--workspace", str(repo2), "--expected-version", str(version), "--json"], "update")
        c3, _, _, conflict = _bot_cli(ctx, "O06", base, env, args + ["bot", "update", str(bid), "--workspace", str(repo), "--expected-version", str(version), "--json"], "update-stale")
        ws = (updated.get("config") or {}).get("default_workspace") if isinstance(updated, dict) else None
        ok = c1 == 0 and c2 == 0 and c3 != 0 and ws == str(repo2) and updated.get("config_version") == (version + 1 if isinstance(version, int) else None)
        return scenario_result("O06", ok, f"update_exit={c2} stale_exit={c3} default_workspace_repo2={ws == str(repo2)}", [ctx.evidence_file("O06", "update.out"), ctx.evidence_file("O06", "update-stale.err")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


@scenario("O07")
def scenario_o07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "O07")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, bot = _bot_cli(ctx, "O07", base, env, args + ["bot", "create", "O07 Permissions", "--no-project", "--model", "mock/m", "--mode", "request-approval", "--json"], "create")
        bid = bot.get("id") if isinstance(bot, dict) else None
        mode1 = (bot.get("config") or {}).get("permission_mode") if isinstance(bot, dict) else None
        c2, _, _, updated = _bot_cli(ctx, "O07", base, env, args + ["bot", "update", str(bid), "--mode", "assisted", "--expected-version", str(bot.get("config_version") if isinstance(bot, dict) else 1), "--json"], "update")
        mode2 = (updated.get("config") or {}).get("permission_mode") if isinstance(updated, dict) else None
        ok = c1 == 0 and c2 == 0 and mode1 == "request_approval" and mode2 == "assisted"
        return scenario_result("O07", ok, f"initial_mode={mode1} updated_mode={mode2}", [ctx.evidence_file("O07", "update.out")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


@scenario("O08")
def scenario_o08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "O08")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, bot = _bot_cli(ctx, "O08", base, env, args + ["bot", "create", "O08 Lifecycle", "--no-project", "--model", "mock/m", "--json"], "create")
        bid = bot.get("id") if isinstance(bot, dict) else None
        c2, _, _, paused = _bot_cli(ctx, "O08", base, env, args + ["bot", "pause", str(bid), "--json"], "pause")
        c3, _, _, resumed = _bot_cli(ctx, "O08", base, env, args + ["bot", "resume", str(bid), "--json"], "resume")
        ok = c1 == 0 and c2 == 0 and c3 == 0 and paused.get("lifecycle") == "paused" and resumed.get("lifecycle") == "active"
        return scenario_result("O08", ok, f"paused={paused.get('lifecycle') if isinstance(paused, dict) else None} resumed={resumed.get('lifecycle') if isinstance(resumed, dict) else None}", [ctx.evidence_file("O08", "pause.out"), ctx.evidence_file("O08", "resume.out")], exit_code=c3)
    finally:
        _kill_processes_matching(str(base))


@scenario("O09")
def scenario_o09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "O09", NOT_RUN,
        "Bot conversation history requires a running Bot chat turn; management CLI has no headless chat send. Session resume itself is verified in N06",
    )


@scenario("O10")
def scenario_o10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "O10")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, bot = _bot_cli(ctx, "O10", base, env, args + ["bot", "create", "O10 Restart", "--no-project", "--model", "mock/m", "--json"], "create")
        bid = bot.get("id") if isinstance(bot, dict) else None
        soul = bot.get("soul_sha256") if isinstance(bot, dict) else None
        _bot_cli(ctx, "O10", base, env, args + ["bot", "pause", str(bid), "--json"], "pause")
        _kill_processes_matching(str(base))
        time.sleep(0.5)
        c2, _, _, shown = _bot_cli(ctx, "O10", base, env, args + ["bot", "show", str(bid), "--json"], "show-after-restart")
        ok = (
            c1 == 0 and c2 == 0 and isinstance(shown, dict)
            and shown.get("id") == bid and shown.get("soul_sha256") == soul and shown.get("lifecycle") == "paused"
        )
        return scenario_result("O10", ok, f"after_restart_exit={c2} same_soul={isinstance(shown, dict) and shown.get('soul_sha256') == soul} lifecycle={shown.get('lifecycle') if isinstance(shown, dict) else None}", [ctx.evidence_file("O10", "show-after-restart.out")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


# ── P: Group, Worker and Task ────────────────────────────────────────────────

def _make_two_bots(ctx: Context, scenario_id: str, base: Path, repo: Path, config: Path, env: dict[str, str]):
    args = _bot_cli_args(repo, config, base / "home")
    c1, _, _, b1 = _bot_cli(ctx, scenario_id, base, env, args + ["bot", "create", f"{scenario_id} A", "--no-project", "--model", "mock/m", "--json"], "bot-a")
    c2, _, _, b2 = _bot_cli(ctx, scenario_id, base, env, args + ["bot", "create", f"{scenario_id} B", "--no-project", "--model", "mock/m", "--json"], "bot-b")
    if not (isinstance(b1, dict) and isinstance(b2, dict)):
        raise RuntimeError(f"bot create failed: {c1}/{c2}")
    return args, b1, b2


@scenario("P01")
def scenario_p01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "P01")
    try:
        args, b1, b2 = _make_two_bots(ctx, "P01", base, repo, config, env)
        code, _, _, group = _bot_cli(ctx, "P01", base, env, args + ["bot", "group", "create", "P01 Group", "--member", b1["id"], "--member", b2["id"], "--json"], "group-create")
        ok = _bot_ok(code, group) and isinstance(group, dict) and group.get("id", "").startswith("bgroup_") and len(group.get("members") or []) == 2
        return scenario_result("P01", ok, f"exit={code} group={group.get('id') if isinstance(group, dict) else None} members={len(group.get('members') or []) if isinstance(group, dict) else 0}", [ctx.evidence_file("P01", "group-create.out")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("P02")
def scenario_p02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "P02")
    try:
        args, b1, b2 = _make_two_bots(ctx, "P02", base, repo, config, env)
        _, _, _, group = _bot_cli(ctx, "P02", base, env, args + ["bot", "group", "create", "P02 Group", "--member", b1["id"], "--member", b2["id"], "--json"], "group-create")
        gid = group.get("id") if isinstance(group, dict) else None
        code, _, _, chat = _bot_cli(ctx, "P02", base, env, args + ["bot", "group", "chat", str(gid), "--member", b1["id"], "--no-project", "--json"], "group-chat", timeout=45)
        ok = code == 0 and isinstance(chat, dict) and bool(chat.get("session_id") or chat.get("session") or chat.get("id"))
        return scenario_result("P02", ok, f"exit={code} chat_keys={sorted(chat.keys()) if isinstance(chat, dict) else None}", [ctx.evidence_file("P02", "group-chat.out")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("P03")
def scenario_p03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, repo2, config, env = _bot_setup(ctx, "P03", two_repos=True)
    assert repo2 is not None
    try:
        args, b1, b2 = _make_two_bots(ctx, "P03", base, repo, config, env)
        _, _, _, group = _bot_cli(ctx, "P03", base, env, args + ["bot", "group", "create", "P03 Group", "--member", b1["id"], "--member", b2["id"], "--json"], "group-create")
        gid = group.get("id") if isinstance(group, dict) else None
        c1, _, _, chat1 = _bot_cli(ctx, "P03", base, env, args + ["bot", "group", "chat", str(gid), "--member", b1["id"], "--project", str(repo), "--json"], "chat-repo1", timeout=45)
        c2, _, _, chat2 = _bot_cli(ctx, "P03", base, env, args + ["bot", "group", "chat", str(gid), "--member", b1["id"], "--project", str(repo2), "--json"], "chat-repo2", timeout=45)
        sid1 = chat1.get("session_id") or chat1.get("session") or chat1.get("id") if isinstance(chat1, dict) else None
        sid2 = chat2.get("session_id") or chat2.get("session") or chat2.get("id") if isinstance(chat2, dict) else None
        ok = c1 == 0 and c2 == 0 and bool(sid1) and bool(sid2) and sid1 != sid2
        return scenario_result("P03", ok, f"exit1={c1} exit2={c2} distinct_sessions={bool(sid1 and sid2 and sid1 != sid2)}", [ctx.evidence_file("P03", "chat-repo1.out"), ctx.evidence_file("P03", "chat-repo2.out")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


@scenario("P04")
def scenario_p04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "P04")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        _, _, _, bot = _bot_cli(ctx, "P04", base, env, args + ["bot", "create", "P04 Worker Bot", "--workspace", str(repo), "--model", "mock/m", "--json"], "bot")
        bid = bot.get("id") if isinstance(bot, dict) else None
        c_task, _, _, task = _bot_cli(ctx, "P04", base, env, args + ["bot", "task", "create", str(bid), "--title", "P04 Task", "--workspace", str(repo), "--json"], "task-create")
        tid = task.get("id") if isinstance(task, dict) else None
        c_start, _, _, started = _bot_cli(ctx, "P04", base, env, args + ["bot", "task", "start", str(bid), str(tid), "--expected-version", str(task.get("version", 1) if isinstance(task, dict) else 1), "--json"], "task-start", timeout=45)
        (repo / "README.md").write_text("P04 worker base\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(repo), "-c", "user.name=Qualification", "-c", "user.email=qualification@example.invalid", "add", "-A"], check=False, capture_output=True)
        subprocess.run(["git", "-C", str(repo), "-c", "user.name=Qualification", "-c", "user.email=qualification@example.invalid", "commit", "-m", "base"], check=False, capture_output=True)
        c_worker, _, _, worker = _bot_cli(ctx, "P04", base, env, args + ["bot", "worker", "create", str(bid), "--task", str(tid), "--title", "P04 Worker", "--brief", "Report readiness without editing files", "--read-only", "--json"], "worker-create", timeout=60)
        ok = c_task == 0 and c_start == 0 and c_worker == 0 and isinstance(worker, dict) and worker.get("id", "").startswith("bworker_")
        return scenario_result("P04", ok, f"task_exit={c_task} start_exit={c_start} worker_exit={c_worker} worker={worker.get('id') if isinstance(worker, dict) else None}", [ctx.evidence_file("P04", "worker-create.out"), ctx.evidence_file("P04", "worker-create.err")], exit_code=c_worker)
    finally:
        _kill_processes_matching(str(base))


@scenario("P05")
def scenario_p05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("P05", NOT_RUN, "concurrent Worker execution requires scripted multi-Worker model scheduling; not implemented in the CLI runner")


@scenario("P06")
def scenario_p06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("P06", NOT_RUN, "Worker cancellation needs an active scripted Worker run; not implemented in the CLI runner")


@scenario("P07")
def scenario_p07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("P07", NOT_RUN, "Worker retry semantics need a scripted failing Worker; not implemented in the CLI runner")


@scenario("P08")
def scenario_p08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "P08")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        _, _, _, bot = _bot_cli(ctx, "P08", base, env, args + ["bot", "create", "P08 Deliverable Bot", "--workspace", str(repo), "--model", "mock/m", "--json"], "bot")
        bid = bot.get("id") if isinstance(bot, dict) else None
        c_task, _, _, task = _bot_cli(ctx, "P08", base, env, args + ["bot", "task", "create", str(bid), "--title", "P08 Delivery", "--workspace", str(repo), "--accept-workspace-file", "deliverable.txt", "--json"], "task-create")
        tid = task.get("id") if isinstance(task, dict) else None
        version = task.get("version", 1) if isinstance(task, dict) else 1
        c_start, _, _, started = _bot_cli(ctx, "P08", base, env, args + ["bot", "task", "start", str(bid), str(tid), "--expected-version", str(version), "--bind-home", "--json"], "task-start", timeout=45)
        (repo / "deliverable.txt").write_text("qualified delivery evidence\n", encoding="utf-8")
        version2 = started.get("version", version + 1) if isinstance(started, dict) else version + 1
        c_done, _, _, done = _bot_cli(ctx, "P08", base, env, args + ["bot", "task", "complete", str(bid), str(tid), "--evidence", "workspace_file:deliverable.txt", "--user-accept", "--expected-version", str(version2), "--json"], "task-complete", timeout=45)
        ok = c_task == 0 and c_start == 0 and c_done == 0 and isinstance(done, dict) and done.get("state") == "done"
        return scenario_result("P08", ok, f"task_exit={c_task} start_exit={c_start} complete_exit={c_done} state={done.get('state') if isinstance(done, dict) else None}", [ctx.evidence_file("P08", "task-complete.out"), ctx.evidence_file("P08", "task-complete.err")], exit_code=c_done)
    finally:
        _kill_processes_matching(str(base))


@scenario("P09")
def scenario_p09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("P09", NOT_RUN, "Worker-produced delivery requires a completed scripted Worker run; task file-evidence completion is covered in P08")


@scenario("P10")
def scenario_p10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "P10")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        _, _, _, bot = _bot_cli(ctx, "P10", base, env, args + ["bot", "create", "P10 Negative Bot", "--workspace", str(repo), "--model", "mock/m", "--json"], "bot")
        bid = bot.get("id") if isinstance(bot, dict) else None
        c_task, _, _, task = _bot_cli(ctx, "P10", base, env, args + ["bot", "task", "create", str(bid), "--title", "P10 Missing evidence", "--workspace", str(repo), "--accept-workspace-file", "missing-deliverable.txt", "--json"], "task-create")
        tid = task.get("id") if isinstance(task, dict) else None
        version = task.get("version", 1) if isinstance(task, dict) else 1
        c_start, _, _, started = _bot_cli(ctx, "P10", base, env, args + ["bot", "task", "start", str(bid), str(tid), "--expected-version", str(version), "--bind-home", "--json"], "task-start", timeout=45)
        version2 = started.get("version", version + 1) if isinstance(started, dict) else version + 1
        c_done, out, err, failed = _bot_cli(ctx, "P10", base, env, args + ["bot", "task", "complete", str(bid), str(tid), "--evidence", "workspace_file:missing-deliverable.txt", "--user-accept", "--expected-version", str(version2), "--json"], "task-complete-missing", timeout=45)
        _, _, _, shown = _bot_cli(ctx, "P10", base, env, args + ["bot", "task", "show", str(bid), str(tid), "--json"], "task-show")
        state = shown.get("state") if isinstance(shown, dict) else None
        message = out + err
        ok = c_task == 0 and c_start == 0 and c_done != 0 and state != "done" and ("deliverable" in message.lower() or "evidence" in message.lower() or "文件" in message or "证据" in message)
        return scenario_result("P10", ok, f"complete_exit={c_done} state={state} evidence_rejected={c_done != 0 and state != 'done'}", [ctx.evidence_file("P10", "task-complete-missing.err"), ctx.evidence_file("P10", "task-complete-missing.out")], exit_code=c_done)
    finally:
        _kill_processes_matching(str(base))


# ── Q: Schedule and automation management ───────────────────────────────────

def _schedule_add(ctx: Context, scenario_id: str, base, env, args, *extra: str, name: str = "schedule-add"):
    return _bot_cli(ctx, scenario_id, base, env, args + ["schedule", "add", "--name", f"{scenario_id} Schedule", *extra], name)


@scenario("Q01")
def scenario_q01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "Q01")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, added = _schedule_add(ctx, "Q01", base, env, args, "--command", "echo q01", "--every", "3600", "--json")
        sid = added.get("id") if isinstance(added, dict) else None
        c2, _, _, shown = _bot_cli(ctx, "Q01", base, env, args + ["schedule", "show", str(sid), "--json"], "schedule-show")
        ok = c1 == 0 and c2 == 0 and bool(sid) and isinstance(shown, dict) and shown.get("name") == "Q01 Schedule" and shown.get("trigger", {}).get("kind") == "every"
        return scenario_result("Q01", ok, f"add_exit={c1} show_exit={c2} trigger={shown.get('trigger', {}).get('kind') if isinstance(shown, dict) else None}", [ctx.evidence_file("Q01", "schedule-show.out")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


@scenario("Q02")
def scenario_q02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "Q02")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        _, _, _, bot = _bot_cli(ctx, "Q02", base, env, args + ["bot", "create", "Q02 Event Bot", "--no-project", "--model", "mock/m", "--json"], "bot")
        bid = bot.get("id") if isinstance(bot, dict) else None
        code, out, err, rule = _bot_cli(ctx, "Q02", base, env, args + ["bot", "automation", "create", str(bid), "--name", "Q02 Event Rule", "--prompt", "Handle the worker event", "--on", "worker_terminal", "--no-project", "--json"], "automation-create")
        ok = _bot_ok(code, rule) and isinstance(rule, dict) and (rule.get("trigger") or {}).get("kind") == "event"
        return scenario_result("Q02", ok, f"exit={code} trigger={rule.get('trigger') if isinstance(rule, dict) else None}", [ctx.evidence_file("Q02", "automation-create.out"), ctx.evidence_file("Q02", "automation-create.err")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("Q03")
def scenario_q03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "Q03")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        code, out, err, added = _schedule_add(ctx, "Q03", base, env, args, "--no-project", "--model", "mock/m", "--agent-goal", "Projectless reminder", "--every", "3600", "--json")
        ok = _bot_ok(code, added) and isinstance(added, dict) and added.get("workspace") in (None, "") and (added.get("action") or {}).get("kind") in ("agent", "agent_goal")
        return scenario_result("Q03", ok, f"exit={code} workspace={added.get('workspace') if isinstance(added, dict) else None} action={added.get('action', {}).get('kind') if isinstance(added, dict) else None}", [ctx.evidence_file("Q03", "schedule-add.out"), ctx.evidence_file("Q03", "schedule-add.err")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("Q04")
def scenario_q04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "Q04")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, added = _schedule_add(ctx, "Q04", base, env, args, "--command", "echo q04", "--every", "3600", "--json")
        sid = added.get("id") if isinstance(added, dict) else None
        c2, _, _, granted = _bot_cli(ctx, "Q04", base, env, args + ["schedule", "grant", str(sid), "--allow-external-side-effects", "--json"], "schedule-grant")
        grant = granted.get("unattended_grant") if isinstance(granted, dict) else None
        ok = c1 == 0 and c2 == 0 and isinstance(grant, dict) and "shell" in (grant.get("actions") or []) and grant.get("external_side_effects") is True
        return scenario_result("Q04", ok, f"grant_exit={c2} actions={grant.get('actions') if isinstance(grant, dict) else None} external={grant.get('external_side_effects') if isinstance(grant, dict) else None}", [ctx.evidence_file("Q04", "schedule-grant.out")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


def _schedule_pause_resume(ctx: Context, scenario_id: str, pause: bool) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, scenario_id)
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, added = _schedule_add(ctx, scenario_id, base, env, args, "--command", "echo pause", "--every", "3600", "--json")
        sid = added.get("id") if isinstance(added, dict) else None
        action = "pause" if pause else "resume"
        c2, out2, err2, _ = _bot_cli(ctx, scenario_id, base, env, args + ["schedule", action, str(sid)], f"schedule-{action}")
        c3, _, _, shown = _bot_cli(ctx, scenario_id, base, env, args + ["schedule", "show", str(sid), "--json"], "schedule-show")
        enabled = shown.get("enabled") if isinstance(shown, dict) else None
        ok = c1 == 0 and c2 == 0 and c3 == 0 and enabled is (not pause)
        return scenario_result(scenario_id, ok, f"{action}_exit={c2} enabled={enabled}", [ctx.evidence_file(scenario_id, "schedule-show.out"), ctx.evidence_file(scenario_id, f"schedule-{action}.err")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


@scenario("Q05")
def scenario_q05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _schedule_pause_resume(ctx, "Q05", pause=True)


@scenario("Q06")
def scenario_q06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _schedule_pause_resume(ctx, "Q06", pause=False)


@scenario("Q07")
def scenario_q07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("Q07", NOT_RUN, "schedule retry/backoff needs a failing dispatched run; management commands are covered in Q01/Q04/Q05/Q06")


@scenario("Q08")
def scenario_q08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "Q08")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        c1, _, _, added = _schedule_add(ctx, "Q08", base, env, args, "--command", "echo cancel", "--every", "3600", "--json")
        sid = added.get("id") if isinstance(added, dict) else None
        c2, _, _, result = _bot_cli(ctx, "Q08", base, env, args + ["schedule", "cancel", str(sid), "--json"], "schedule-cancel")
        ok = c1 == 0 and c2 == 0 and isinstance(result, (dict, list))
        return scenario_result("Q08", ok, f"cancel_exit={c2} result_type={type(result).__name__}", [ctx.evidence_file("Q08", "schedule-cancel.out")], exit_code=c2)
    finally:
        _kill_processes_matching(str(base))


@scenario("Q09")
def scenario_q09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base, repo, _repo2, config, env = _bot_setup(ctx, "Q09")
    try:
        args = _bot_cli_args(repo, config, base / "home")
        _, _, _, bot = _bot_cli(ctx, "Q09", base, env, args + ["bot", "create", "Q09 Budget Bot", "--no-project", "--model", "mock/m", "--json"], "bot")
        bid = bot.get("id") if isinstance(bot, dict) else None
        code, out, err, rule = _bot_cli(ctx, "Q09", base, env, args + ["bot", "automation", "create", str(bid), "--name", "Q09 Budget Rule", "--prompt", "Respect the budget", "--every-secs", "3600", "--grant-unattended", "--allow-external-side-effects", "--max-model-requests", "2", "--max-duration-secs", "60", "--json"], "automation-create")
        budget = rule.get("budget") if isinstance(rule, dict) else None
        ok = _bot_ok(code, rule) and isinstance(budget, dict) and budget.get("max_model_requests") == 2 and budget.get("max_duration_secs") == 60
        return scenario_result("Q09", ok, f"exit={code} budget={budget}", [ctx.evidence_file("Q09", "automation-create.out"), ctx.evidence_file("Q09", "automation-create.err")], exit_code=code)
    finally:
        _kill_processes_matching(str(base))


@scenario("Q10")
def scenario_q10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult("Q10", NOT_RUN, "Worker wake and crash recovery orchestration is not driven by the CLI runner; worker/task lifecycle primitives are covered in P04/P08/P10")




# ── T: packaging and lifecycle ───────────────────────────────────────────────

def _pid_alive(pid: int) -> bool:
    import ctypes
    kernel32 = ctypes.windll.kernel32
    handle = kernel32.OpenProcess(0x1000, False, int(pid))
    if not handle:
        return False
    try:
        exit_code = ctypes.c_ulong()
        if not kernel32.GetExitCodeProcess(handle, ctypes.byref(exit_code)):
            return False
        return exit_code.value == 259  # STILL_ACTIVE
    finally:
        kernel32.CloseHandle(handle)


def _cargo_target_dir() -> Path:
    raw = os.environ.get("CARGO_TARGET_DIR")
    return Path(raw) if raw else ROOT / "target"


def _desktop_rc_root() -> Path:
    return _cargo_target_dir() / "desktop-rc-windows"


def _desktop_rc_marker() -> Path:
    return EVIDENCE_DIR / "builds" / "desktop-rc-path.txt"


@scenario("T01")
def scenario_t01(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    evidence = EVIDENCE_DIR / "builds" / "release-build.log"
    evidence.parent.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env["CARGO_NET_OFFLINE"] = "true"
    env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
    target = Path(env["CARGO_TARGET_DIR"])
    command = [
        "cargo", "build", "--release", "--locked", "-p", "leveler-cli",
        "-p", "leveler-win-confine", "-p", "leveler-computer-use", "--bins",
    ]
    try:
        completed = subprocess.run(
            command, cwd=str(ROOT), env=env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            timeout=2400, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        code = completed.returncode
        out = completed.stdout.decode("utf-8", errors="replace")
    except subprocess.TimeoutExpired as error:
        code = 124
        out = (error.stdout or b"").decode("utf-8", errors="replace") + "\n[runner] timeout\n"
    evidence.write_text("$ " + " ".join(command) + f"\ncwd: {ROOT}\nexit_code: {code}\n--- output ---\n{out}", encoding="utf-8")
    binary = target / "release" / "leveler.exe"
    version = ""
    if code == 0 and binary.is_file():
        probe = subprocess.run(
            [str(binary), "--version"], capture_output=True, text=True, timeout=30,
            encoding="utf-8", errors="replace",
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        version = (probe.stdout or probe.stderr).strip()
    ok = code == 0 and binary.is_file() and bool(version) and "UNTRUSTED" not in version
    return scenario_result(
        "T01", ok,
        f"exit={code} binary={binary.is_file()} version={version!r}",
        [evidence], "cargo build --release --locked -p leveler-cli -p leveler-win-confine -p leveler-computer-use --bins", code,
    )


@scenario("T02")
def scenario_t02(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    node = NODE_EXE
    if not node.is_file():
        return ScenarioResult("T02", EXTERNAL_TOOLCHAIN_UNAVAILABLE, f"portable Node.js missing at {node}")
    target = _cargo_target_dir()
    release = target / "release"
    missing = [name for name in ("leveler.exe", "leveler-confine.exe", "leveler-computer-use.exe") if not (release / name).is_file()]
    if missing:
        return ScenarioResult("T02", NOT_RUN, f"release prerequisites missing: {', '.join(missing)} (run T01 first)")
    out = _desktop_rc_root()
    log = EVIDENCE_DIR / "builds" / "desktop-package.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env["PATH"] = str(node.parent) + os.pathsep + env.get("PATH", "")
    env.pop("ELECTRON_RUN_AS_NODE", None)
    command = [str(node), str(DESKTOP_DIR / "scripts" / "package-windows.mjs"), "--binary", str(release / "leveler.exe"), "--out", str(out)]
    try:
        completed = subprocess.run(
            command, cwd=str(DESKTOP_DIR), env=env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            timeout=1200, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        code = completed.returncode
        text = completed.stdout.decode("utf-8", errors="replace")
    except subprocess.TimeoutExpired as error:
        code = 124
        text = (error.stdout or b"").decode("utf-8", errors="replace") + "\n[runner] timeout\n"
    log.write_text("$ " + " ".join(command) + f"\ncwd: {DESKTOP_DIR}\nexit_code: {code}\n--- output ---\n{text}", encoding="utf-8")
    packaged = out / "CodeLeveler-win32-x64" / "CodeLeveler.exe"
    manifest = out / "manifest.json"
    ok = code == 0 and packaged.is_file()
    if ok:
        _desktop_rc_marker().parent.mkdir(parents=True, exist_ok=True)
        _desktop_rc_marker().write_text(str(packaged), encoding="utf-8")
    return scenario_result(
        "T02", ok, f"exit={code} packaged_exe={packaged.is_file()} manifest={manifest.is_file()}",
        [log, manifest if manifest.is_file() else log], "node scripts/package-windows.mjs", code,
    )


def _portable_scenario(ctx: Context, scenario_id: str, label: str) -> ScenarioResult:
    marker = _desktop_rc_marker()
    if not marker.is_file():
        return ScenarioResult(scenario_id, NOT_RUN, "packaged Desktop unavailable (T02 not run or failed)")
    packaged = Path(marker.read_text(encoding="utf-8").strip())
    if not packaged.is_file():
        return ScenarioResult(scenario_id, NOT_RUN, f"packaged Desktop missing at {packaged}")
    base = ctx.new_dir(scenario_id)
    target_dir = base / label
    shutil.copytree(packaged.parent, target_dir, ignore=shutil.ignore_patterns("*.pdb"))
    exe = target_dir / packaged.name
    env = _desktop_env(ctx, base)
    env["LEVELER_DESKTOP_EXECUTABLE"] = str(exe)
    out_dir = ctx.evidence_file(scenario_id, "desktop")
    shutil.rmtree(out_dir, ignore_errors=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    env["LEVELER_ACCEPTANCE_OUTPUT"] = str(out_dir)
    log = ctx.evidence_file(scenario_id, "portable-run.log")
    command = [str(NODE_EXE), str(DESKTOP_DIR / "scripts" / "windows-desktop-platform.mjs"), "--check=window"]
    try:
        completed = subprocess.run(
            command, cwd=str(DESKTOP_DIR), env=env,
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
        )
        code, stdout, stderr = completed.returncode, completed.stdout, completed.stderr
    except subprocess.TimeoutExpired:
        code, stdout, stderr = 124, "", "timeout"
    finally:
        _kill_processes_matching(str(base))
    log.write_text(f"$ {' '.join(command)}\nexit_code: {code}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}", encoding="utf-8")
    evidence = out_dir / "platform-window.json"
    if not evidence.is_file():
        return scenario_result(scenario_id, False, f"packaged launch produced no evidence (exit={code})", [log], exit_code=code)
    data = json.loads(evidence.read_text(encoding="utf-8"))
    ok = bool(data.get("passed")) and not data.get("page_errors")
    return scenario_result(
        scenario_id, code == 0 and ok,
        f"portable_exe={exe} launched={bool(data.get('window'))} passed={data.get('passed')} cwd={target_dir}",
        [evidence, log], "packaged CodeLeveler.exe window probe", code,
    )


@scenario("T03")
def scenario_t03(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _portable_scenario(ctx, "T03", "portable")


@scenario("T04")
def scenario_t04(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _portable_scenario(ctx, "T04", "安装 目录 With Spaces")


@scenario("T05")
def scenario_t05(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return _portable_scenario(ctx, "T05", "中文资源目录")


@scenario("T06")
def scenario_t06(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    marker = _desktop_rc_marker()
    if not marker.is_file():
        return ScenarioResult("T06", NOT_RUN, "packaged Desktop unavailable (T02 not run or failed)")
    packaged = Path(marker.read_text(encoding="utf-8").strip())
    root = packaged.parent
    runtime = root / "resources" / "runtime" / "leveler.exe"
    if not runtime.is_file():
        return scenario_result("T06", False, f"bundled runtime not found at {runtime}")
    version = subprocess.run(
        [str(runtime), "--version"], capture_output=True, text=True, timeout=30,
        encoding="utf-8", errors="replace",
    ).stdout.strip()
    manifest = _desktop_rc_root() / "manifest.json"
    manifest_text = manifest.read_text(encoding="utf-8") if manifest.is_file() else ""
    ok = "UNTRUSTED" not in version and "1.0.32" in version and runtime.is_file() and bool(manifest_text)
    log = ctx.evidence_file("T06", "bundled-runtime.txt")
    log.write_text(f"packaged={packaged}\nruntime={runtime}\nversion={version}\nmanifest={manifest}\n", encoding="utf-8")
    return scenario_result("T06", ok, f"bundled_runtime={runtime.is_file()} version={version!r}", [log])


@scenario("T07")
def scenario_t07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "T07", BLOCKED_ENVIRONMENT,
        "NSIS per-user installer writes registry/Start Menu and was not executed under the authorization boundary (no isolated Windows account/machine); isolated portable unpack is covered by T03",
    )


@scenario("T08")
def scenario_t08(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "T08", BLOCKED_ENVIRONMENT,
        "isolated upgrade over an installed version requires executing the NSIS installer; not authorized without an isolated Windows account/VM",
    )


@scenario("T09")
def scenario_t09(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    return ScenarioResult(
        "T09", BLOCKED_ENVIRONMENT,
        "isolated uninstall requires executing the NSIS installer/uninstaller; not authorized without an isolated Windows account/VM",
    )


@scenario("T10")
def scenario_t10(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("T10")
    repo, config, env = prepare_mock_project(ctx, base)
    ready = base / "ready.json"
    log = ctx.evidence_file("T10", "serve-exit.log")
    stop_log = ctx.evidence_file("T10", "runtime-stop.txt")
    common = ["--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home")]
    proc, handle = start_process(ctx, ["serve", *common, "--ready-json", str(ready)], cwd=base, env=env, log_path=log)
    try:
        if not wait_for_path(ready, 25):
            return scenario_result("T10", False, "serve did not become ready", [log])
        info = json.loads(ready.read_text(encoding="utf-8-sig"))
        pid = int(info.get("pid") or 0)
        code, out, err = ctx.run(["runtime", "stop", *common], cwd=base, env=env, timeout=25, evidence_path=stop_log)
        try:
            exit_code = proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            exit_code = None
        alive = _pid_alive(pid) if pid else False
        if alive:
            kill_tree(pid)
        remaining = subprocess.run(
            ["powershell", "-NoProfile", "-Command",
             "Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('leveler.exe','leveler-confine.exe','leveler-computer-use.exe') -and $_.CommandLine -like '*" + str(base) + "*' } | Measure-Object | Select-Object -ExpandProperty Count"],
            capture_output=True, text=True, timeout=20,
        ).stdout.strip()
        ok = code == 0 and exit_code == 0 and not alive
        return scenario_result(
            "T10", ok,
            f"stop_exit={code} serve_exit={exit_code} pid_alive={alive} leftover_matches={remaining}",
            [log, stop_log], "leveler runtime stop", code,
        )
    finally:
        stop_process(proc, handle)
        _kill_processes_matching(str(base))


@scenario("N07")
def scenario_n07(ctx: Context, cfg: RunnerConfig) -> ScenarioResult:
    base = ctx.new_dir("N07")
    repo, config, env = prepare_mock_project(ctx, base)
    requests = {"n": 0}

    def blocking(_request, _provider):
        requests["n"] += 1
        time.sleep(30)
        return [{"role": "assistant", "content": "late"}]

    ctx._mock.reset(blocking)
    log_path = ctx.evidence_file("N07", "cli-cancel.jsonl")
    started = time.perf_counter()
    proc = subprocess.Popen(
        [str(ctx.binary), "--repo", str(repo), "--config-dir", str(config), "--home", str(base / "home"),
         "run", "N07 cancel in flight", "--output", "jsonl", "--control-channel", "jsonl",
         "--auto-approve", "--permission", "assisted", "--model", "mock/m"],
        cwd=str(repo), env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    deadline = time.time() + 20
    while time.time() < deadline and requests["n"] == 0 and proc.poll() is None:
        time.sleep(0.05)
    cancel_sent = proc.poll() is None
    if cancel_sent and proc.stdin is not None:
        proc.stdin.write(b'{"type":"cancel"}\n')
        proc.stdin.flush()
    try:
        out, err = proc.communicate(timeout=15)
        exit_code = proc.returncode
    except subprocess.TimeoutExpired:
        kill_tree(proc.pid)
        out, err = proc.communicate(timeout=10)
        exit_code = 124
    elapsed_ms = int((time.perf_counter() - started) * 1000)
    text = out.decode("utf-8", errors="replace")
    err_text = err.decode("utf-8", errors="replace")
    log_path.write_text(
        f"exit_code={exit_code} elapsed_ms={elapsed_ms} provider_requests={requests['n']} cancel_sent={cancel_sent}\n"
        f"--- stdout ---\n{text}\n--- stderr ---\n{err_text}",
        encoding="utf-8",
    )
    ok = (
        cancel_sent
        and exit_code == 130
        and "cancel_accepted" in text
        and "session_completed" not in text
        and elapsed_ms < 15000
    )
    return scenario_result(
        "N07", ok,
        f"cancel_sent={cancel_sent} exit={exit_code} elapsed_ms={elapsed_ms} cancel_accepted={'cancel_accepted' in text} completed={'session_completed' in text}",
        [log_path], "leveler run --control-channel jsonl cancel", exit_code,
    )




def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("list")

    def add_run_args(target):
        target.add_argument("--binary", default=os.environ.get("LEVELER_BINARY"))
        target.add_argument("--stage", help="group letter A..T, or all")
        target.add_argument("--scenario", action="append", help="scenario id (repeatable)")
        target.add_argument("--rerun-failed", action="store_true")
        target.add_argument("--force", action="store_true")
        target.add_argument("--keep-work", action="store_true")

    add_run_args(sub.add_parser("run"))
    sub.add_parser("state")
    sub.add_parser("verify-evidence")
    return parser.parse_args(argv)


def verify_evidence() -> int:
    data = load_results()
    missing = []
    for scenario_id, record in sorted(data.get("scenarios", {}).items()):
        if record.get("status") == PASS:
            for relative in record.get("evidence", []) or []:
                path = (STATE_DIR / relative) if not Path(relative).is_absolute() else Path(relative)
                # A captured stderr file may legitimately be empty when the
                # command produced no diagnostics; existence is the evidence.
                if not path.is_file():
                    missing.append((scenario_id, relative))
        if record.get("status") not in READY_STATUSES:
            missing.append((scenario_id, f"invalid status {record.get('status')}"))
    if missing:
        print("verify-evidence: FAIL")
        for scenario_id, reason in missing:
            print(f"  {scenario_id}: {reason}")
        return 1
    passed = sum(1 for r in data.get("scenarios", {}).values() if r.get("status") == PASS)
    print(f"verify-evidence: PASS ({passed} PASS records, all evidence files present)")
    return 0


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    if args.command == "list":
        for group, items in SCENARIO_GROUPS.items():
            for scenario_id, title in items:
                mark = "*" if scenario_id in IMPLEMENTATIONS else " "
                print(f"{mark} {scenario_id} {title}")
        return 0
    if args.command == "state":
        data = load_results()
        counts: dict[str, int] = {}
        for record in data.get("scenarios", {}).values():
            counts[record.get("status", "UNKNOWN")] = counts.get(record.get("status", "UNKNOWN"), 0) + 1
        print(json.dumps({
            "updated_at": data.get("updated_at"),
            "implemented": sorted(IMPLEMENTATIONS),
            "counts": counts,
            "total": len(ALL_SCENARIOS),
        }, ensure_ascii=False, indent=2))
        return 0
    if args.command == "verify-evidence":
        return verify_evidence()

    run_args = args
    binary = Path(run_args.binary).resolve() if run_args.binary else None
    if binary is None or not binary.is_file():
        print("runner: pass --binary <path to leveler.exe>", file=sys.stderr)
        return 2
    if sys.platform != "win32":
        print("runner: Windows native execution required", file=sys.stderr)
        return 2
    selected: list[tuple[str, str]] = []
    if run_args.stage and run_args.stage.lower() != "all":
        group = run_args.stage.upper()
        if group not in SCENARIO_GROUPS:
            print(f"runner: unknown stage {run_args.stage}", file=sys.stderr)
            return 2
        selected.extend(SCENARIO_GROUPS[group])
    else:
        selected.extend(ALL_SCENARIOS)
    if run_args.scenario:
        wanted = set()
        for raw in run_args.scenario:
            wanted.update(part.strip().upper() for part in raw.split(",") if part.strip())
        known = {scenario_id for scenario_id, _ in ALL_SCENARIOS}
        unknown = sorted(wanted - known)
        if unknown:
            print(f"runner: unknown scenario(s): {', '.join(unknown)}", file=sys.stderr)
            return 2
        selected = [(scenario_id, title) for scenario_id, title in ALL_SCENARIOS if scenario_id in wanted]

    SCENARIO_DIR.mkdir(parents=True, exist_ok=True)
    work_root = Path(tempfile.mkdtemp(prefix="wq"))
    evidence_root = EVIDENCE_DIR / "qualification"
    ctx = Context(binary, work_root, evidence_root)
    mock = MockProvider().start()
    ctx._mock = mock
    results = load_results()
    identity = {
        "binary": str(binary),
        "sha256": sha256_file(binary),
        "version": "",
        "runner_started": utc_now(),
        "commit": subprocess.run(
            ["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True, text=True
        ).stdout.strip(),
        "work_root": str(work_root),
    }
    try:
        version = subprocess.run(
            [str(binary), "--version"], capture_output=True, text=True, timeout=30
        )
        identity["version"] = (version.stdout or version.stderr).strip()
    except Exception as error:
        identity["version"] = f"error: {error}"
    (SCENARIO_DIR / "candidate-run-identity.json").write_text(
        json.dumps(identity, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"runner: binary={binary} sha256={identity['sha256'][:12]} version={identity['version']!r}")

    failures = 0
    blocked = 0
    not_run = 0
    passed = 0
    try:
        for scenario_id, title in selected:
            existing = results["scenarios"].get(scenario_id)
            if (
                existing
                and not run_args.force
                and existing.get("status") == PASS
                and not run_args.rerun_failed
                and existing.get("binary_sha256") == identity["sha256"]
            ):
                passed += 1
                print(f"{scenario_id} {PASS} (cached)")
                continue
            result = execute_scenario(ctx, RunnerConfig(binary=binary, force=run_args.force, rerun_failed=run_args.rerun_failed), scenario_id, title)
            record = {
                "scenario": scenario_id,
                "title": title,
                "status": result.status,
                "detail": result.detail,
                "evidence": result.evidence,
                "command": result.command,
                "exit_code": result.exit_code,
                "duration_ms": result.duration_ms,
                "recorded_at": utc_now(),
                "binary_sha256": identity["sha256"],
            }
            results["scenarios"][scenario_id] = record
            save_results(results)
            if result.status == PASS:
                passed += 1
            elif result.status == FAIL:
                failures += 1
            elif result.status in (NOT_RUN, BLOCKED_ENVIRONMENT, EXTERNAL_TOOLCHAIN_UNAVAILABLE):
                not_run += 1
                if result.status == BLOCKED_ENVIRONMENT:
                    blocked += 1
            print(f"{scenario_id} {result.status} {title}" + (f" — {result.detail}" if result.detail else ""))
    finally:
        mock.stop()
        _kill_processes_matching(str(work_root))
        if not run_args.keep_work:
            shutil.rmtree(work_root, ignore_errors=True)
        else:
            print(f"runner: kept work root {work_root}")
    print(
        f"runner: selected={len(selected)} pass={passed} fail={failures} "
        f"not_run_or_blocked={not_run} blocked={blocked}"
    )
    return 1 if failures else 0


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    raise SystemExit(main(sys.argv[1:]))
