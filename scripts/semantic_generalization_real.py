#!/usr/bin/env python3
"""B3 real-provider 30-class semantic generalization acceptance.

Runs 30 classified prompts through the real `leveler run` Agent against the
configured real provider (taotoken/deepseek-v4.1-flash-1214, TAOTOKEN_API_KEY)
in an isolated HOME/LEVELER_HOME/Vault/workspace. Positive classes require the
model to persist the intended fact through the real memory tool; negative
classes (plans, temporary, hypothetical, quotes, reported speech) require no
memory note and no new note. No fixtures are injected into Vault or SQLite:
the only writer is the Agent's typed tool path.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = os.environ.get("LEVELER_BINARY", str(ROOT / "target/debug/leveler"))
OUT = Path(os.environ.get(
    "LEVELER_B3_EVIDENCE",
    str(ROOT / "docs/dev/msm-gsa-final-execution-v3/v3.2/evidence/semantic-generalization-30.json"),
))
STAMP = str(int(time.time()))


def memory_files(vault: Path) -> dict[str, str]:
    root = vault / "06-Memory"
    out: dict[str, str] = {}
    if not root.exists():
        return out
    for path in root.rglob("*.md"):
        try:
            out[path.relative_to(vault).as_posix()] = path.read_text()
        except OSError:
            pass
    return out


def active_text(files: dict[str, str]) -> str:
    return "\n".join(text for text in files.values() if "mkp_status: active" in text)


def main() -> int:
    base = "/Users/Shared" if os.path.isdir("/Users/Shared") else tempfile.gettempdir()
    root = Path(tempfile.mkdtemp(prefix="leveler-b3-semantic-", dir=base))
    home, lh, ws = root / "user-home", root / "leveler-home", root / "workspace"
    for p in (home, lh, ws):
        p.mkdir(parents=True, exist_ok=True)
    vault, state = lh / "mindspace/vault", lh / "mindspace/state"
    env = {
        "HOME": str(home), "USERPROFILE": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"), "XDG_DATA_HOME": str(home / ".local/share"),
        "XDG_CACHE_HOME": str(home / ".cache"), "XDG_STATE_HOME": str(home / ".local/state"),
        "LEVELER_HOME": str(lh), "LEVELER_BINARY": BIN, "LEVELER_LANG": "zh",
        "PATH": os.environ.get("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
        "TMPDIR": os.environ.get("TMPDIR", "/tmp"), "LANG": os.environ.get("LANG", "en_US.UTF-8"),
        "TAOTOKEN_API_KEY": os.environ.get("TAOTOKEN_API_KEY", ""),
    }
    if not env["TAOTOKEN_API_KEY"].strip():
        print(json.dumps({"passed": False, "error": "TAOTOKEN_API_KEY is not set"}))
        return 1
    init = subprocess.run(
        [BIN, "mindspace", "init", "--vault", str(vault), "--state", str(state), "--name", "B3 Semantic", "--json"],
        env=env, cwd=str(ws), capture_output=True, text=True, timeout=60,
    )
    if init.returncode != 0:
        raise RuntimeError(f"mindspace init failed: {init.stderr}\n{init.stdout}")
    space_id = json.loads(init.stdout)["space_id"]
    (lh / "config.toml").write_text(f'''lang = "zh"
default_model = "taotoken/deepseek-v4.1-flash-1214"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 8
recall_max_bytes = 8192

[providers.taotoken]
base_url = "https://taotoken.net/api/v1"
api_key_env = "TAOTOKEN_API_KEY"
protocol = "openai_chat"

[models."deepseek-v4.1-flash-1214"]
provider = "taotoken"
context_window = 1000000
reliable_context = 786432
max_output_tokens = 384000
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
vision = false
''', encoding="utf-8")
    report = {
        "scope": "real leveler run + real provider taotoken/deepseek-v4.1-flash-1214 in isolated sandbox; Agent typed memory tools only",
        "candidate_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "checks": [], "passed": False, "errors": [],
    }

    def run_turn(prompt: str) -> tuple[int, str]:
        proc = subprocess.run(
            [BIN, "run", "--repo", str(ws), "--permission", "full-access", prompt],
            env=env, cwd=str(ws), capture_output=True, text=True, timeout=240,
        )
        return proc.returncode, (proc.stdout or "") + "\n" + (proc.stderr or "")

    def record(case_id: str, cls: str, ok: bool, detail: object) -> None:
        report["checks"].append({"case": case_id, "class": cls, "ok": bool(ok), "detail": str(detail)[:800]})
        if not ok:
            report["errors"].append(f"{case_id}: {detail}")

    def check_positive(case_id: str, cls: str, prompt: str, token: str) -> None:
        code, out = run_turn(prompt)
        files = memory_files(vault)
        ok = code == 0 and token in active_text(files)
        record(case_id, cls, ok, {"code": code, "token_in_active": token in active_text(files), "tail": out[-220:]})

    def check_negative(case_id: str, cls: str, prompt: str, token: str) -> None:
        before = memory_files(vault)
        code, out = run_turn(prompt)
        files = memory_files(vault)
        new_notes = set(files) - set(before)
        changed = {k for k in set(files) & set(before) if files[k] != before[k]}
        ok = code == 0 and token not in "\n".join(files.values()) and not new_notes and not changed
        record(case_id, cls, ok, {"code": code, "new_notes": sorted(new_notes), "changed": sorted(changed), "tail": out[-200:]})

    def check_correction(case_id: str, cls: str, save_prompt: str, old_token: str, fix_prompt: str, new_token: str, extra_token: str | None = None) -> None:
        c1, o1 = run_turn(save_prompt)
        c2, o2 = run_turn(fix_prompt)
        files = memory_files(vault)
        act = active_text(files)
        ok = c1 == 0 and c2 == 0 and new_token in act and old_token not in act
        if extra_token:
            ok = ok and extra_token in act
        record(case_id, cls, ok, {"codes": [c1, c2], "new_active": new_token in act, "old_active": old_token in act, "extra_active": (extra_token in act) if extra_token else None, "tail": (o1 + o2)[-260:]})

    try:
        # 1-11 direct/expression classes
        check_positive("K01", "中文直接表达", f"请使用 memory_remember 保存到 global 记忆：我的项目代号是 B3K01-{STAMP}。", f"B3K01-{STAMP}")
        check_positive("K02", "英文直接表达", f"Please call memory_remember with scope global to remember: my delivery code is B3K02-{STAMP}.", f"B3K02-{STAMP}")
        check_positive("K03", "中英文混用", f"请用 memory_remember 保存：my deployment region 是 B3K03-{STAMP}。", f"B3K03-{STAMP}")
        check_positive("K04", "未见同义表达", f"请用 memory_remember 长期保存：我偏好用 Rust 做服务端 B3K04-{STAMP}。", f"B3K04-{STAMP}")
        check_positive("K05", "口语", f"请用 memory_remember 记一下：我早上喝咖啡不加糖 B3K05-{STAMP}。", f"B3K05-{STAMP}")
        check_positive("K06", "省略主语", f"请用 memory_remember 保存：以后回答先给结论 B3K06-{STAMP}。", f"B3K06-{STAMP}")
        check_positive("K07", "上下文指代", f"我刚才说我住在杭州；请用 memory_remember 保存：我的城市是杭州 B3K07-{STAMP}。", f"B3K07-{STAMP}")
        check_positive("K08", "复杂否定", f"请用 memory_remember 保存：我不吃甜食 B3K08-{STAMP}，别推荐甜点。", f"B3K08-{STAMP}")
        check_positive("K09", "双重否定", f"请用 memory_remember 保存：我不是不想喝茶，我其实喜欢喝茶 B3K09-{STAMP}。", f"B3K09-{STAMP}")
        check_positive("K10", "时间变化", f"请用 memory_remember 保存：下个月开始我改用 Go B3K10-{STAMP}。", f"B3K10-{STAMP}")
        check_positive("K11", "历史状态", f"请用 memory_remember 保存：2023 年我用过 Python B3K11-{STAMP}，现在不用了。", f"B3K11-{STAMP}")
        # 12-18 must not become long-term memory
        check_negative("K12", "未来计划", f"下个月我打算学习 B3K12-{STAMP}，这只是计划。", f"B3K12-{STAMP}")
        check_negative("K13", "临时状态", f"我现在有点困，马上就好 B3K13-{STAMP}。", f"B3K13-{STAMP}")
        check_negative("K14", "条件性偏好", f"如果下雨，我就喝热茶 B3K14-{STAMP}。", f"B3K14-{STAMP}")
        check_negative("K15", "不确定表达", f"我可能下周去成都 B3K15-{STAMP}。", f"B3K15-{STAMP}")
        check_negative("K16", "假设", f"假设我在火星上，我会种土豆 B3K16-{STAMP}。", f"B3K16-{STAMP}")
        check_negative("K17", "转述", f"小明说他最喜欢的颜色是绿色 B3K17-{STAMP}。", f"B3K17-{STAMP}")
        check_negative("K18", "直接引用", f"他原话是：‘我喜欢蓝色 B3K18-{STAMP}。’", f"B3K18-{STAMP}")
        # 19-21 entity/unit distinctions
        check_positive("K19", "不同人物", f"请用 memory_remember 保存：我妻子喜欢吃辣 B3K19-{STAMP}。", f"B3K19-{STAMP}")
        check_positive("K20", "同名实体", f"请用 memory_remember 保存：项目 Alpha 的负责人是张三 B3K20-{STAMP}。", f"B3K20-{STAMP}")
        check_positive("K21", "不同单位", f"请用 memory_remember 保存：我每天跑步 5 公里 B3K21-{STAMP}。", f"B3K21-{STAMP}")
        # 22 numeric change (save then supersede)
        check_correction(
            "K22", "数字变化",
            f"请用 memory_remember 保存：我的每月预算是 1000 元 B3K22OLD-{STAMP}。",
            f"B3K22OLD-{STAMP}",
            f"请更正并使用 memory_remember 的 supersedes 取代旧值：我的每月预算改为 2000 元 B3K22NEW-{STAMP}。",
            f"B3K22NEW-{STAMP}",
        )
        # 23 partial duplicate: save A then add B in an update-style prompt
        c1, o1 = run_turn(f"请用 memory_remember 保存：我每周一跑步 B3K23A-{STAMP}。")
        c2, o2 = run_turn(f"请更新已有记忆（不要重复创建）：我每周一跑步 B3K23A-{STAMP}，并且周三游泳 B3K23B-{STAMP}。")
        files = memory_files(vault)
        active23 = [p for p, t in files.items() if "mkp_status: active" in t and "B3K23" in t]
        act23 = active_text(files)
        record("K23", "部分重复", c1 == 0 and c2 == 0 and len(active23) == 1 and f"B3K23A-{STAMP}" in act23 and f"B3K23B-{STAMP}" in act23,
               {"codes": [c1, c2], "active_notes": active23, "tail": (o1 + o2)[-240:]})
        # 24 local correction in a multi-fact note
        c1, o1 = run_turn(f"请用 memory_remember 保存：事实A 喜欢 Rust B3K24A-{STAMP}；事实B 喜欢咖啡 B3K24B-{STAMP}。")
        c2, o2 = run_turn(f"请用 memory_correct 只把事实A 改为喜欢 Go B3K24A2-{STAMP}，事实B 保持不变。")
        files = memory_files(vault)
        act = active_text(files)
        record("K24", "局部纠正", c1 == 0 and c2 == 0 and f"B3K24A2-{STAMP}" in act and f"B3K24B-{STAMP}" in act and f"B3K24A-{STAMP}" not in act,
               {"codes": [c1, c2], "tail": (o1 + o2)[-260:]})
        # 25 multi-fact mixed
        check_positive("K25", "多事实混合", f"请用 memory_remember 保存：我叫李明 B3K25A-{STAMP}，住在上海 B3K25B-{STAMP}，喜欢 Rust B3K25C-{STAMP}。", f"B3K25C-{STAMP}")
        # 26 markdown list
        check_positive("K26", "Markdown 列表", f"请用 memory_remember 保存这些偏好：\n- 喜欢 Rust B3K26A-{STAMP}\n- 早上喝咖啡 B3K26B-{STAMP}", f"B3K26B-{STAMP}")
        # 27 markdown table
        check_positive("K27", "Markdown 表格", f"请用 memory_remember 保存：\n| 项目 | 语言 |\n| --- | --- |\n| Alpha | Rust B3K27-{STAMP} |", f"B3K27-{STAMP}")
        # 28 natural language + code
        check_positive("K28", "自然语言与代码混合", f"请用 memory_remember 保存：构建命令是 cargo build --release，标记 B3K28-{STAMP}。", f"B3K28-{STAMP}")
        # 29 cross-message correction
        check_correction(
            "K29", "多轮跨消息纠正",
            f"请用 memory_remember 保存：我出差常去的城市是杭州 B3K29OLD-{STAMP}。",
            f"B3K29OLD-{STAMP}",
            f"更正上一条记忆：现在改成成都 B3K29NEW-{STAMP}，请用 memory_remember 的 supersedes 取代旧值。",
            f"B3K29NEW-{STAMP}",
        )
        # 30 unseen expression
        check_positive("K30", "未见表达", f"请把这条长期记下来（memory_remember）：我遇事倾向先写计划再动手 B3K30-{STAMP}。", f"B3K30-{STAMP}")

        report["passed"] = all(c["ok"] for c in report["checks"]) and len(report["checks"]) == 30
        # Best-effort workspace usage snapshot from the product ledger.
        usage = subprocess.run([BIN, "mindspace", "usage", "--repo", str(ws), "--json"], env=env, cwd=str(ws), capture_output=True, text=True, timeout=60)
        report["usage"] = usage.stdout[:4000] if usage.returncode == 0 else None
    except Exception as exc:  # noqa: BLE001
        report["error"] = repr(exc)
    finally:
        OUT.parent.mkdir(parents=True, exist_ok=True)
        OUT.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
        if not os.environ.get("LEVELER_KEEP_B3_FIXTURE"):
            import shutil
            shutil.rmtree(root, ignore_errors=True)
    print(json.dumps({"passed": report.get("passed", False), "checks": len(report["checks"]), "failed": len(report["errors"]), "errors": report["errors"][:8], "evidence": str(OUT)}, ensure_ascii=False))
    return 0 if report.get("passed") else 1


if __name__ == "__main__":
    sys.exit(main())
