"""Paired release CLI workflows. Each execution owns a new HOME and repository."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time

from engine import ROOT, append, atomic, git, run
from gateway import recorded
from live import selected_revision, tally
from ui_memory import initialize, terminal, persisted_turn


class Failure(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise Failure(reason)


class Session:
    def __init__(self, binary, directory, base, env, relay):
        self.env, self.base, self.binary = env, base, binary
        self.workspace = base/"workspace"
        self.directory, self.relay = directory, relay
        self.home = Path(env["LEVELER_HOME"])
        self.session = None
        self.turns = 0
        self.tools = []
        self.started = time.monotonic()
        self.env.update(GIT_CEILING_DIRECTORIES=str(base), NO_COLOR="1")
        if relay.meta["case_id"] != "REAL-08":
            self.init(self.workspace)
        _,self.vault = initialize(self.env,binary)
        self.init(base/"other")
        for name, text in (("route.txt", "The tracking tag is Bayleaf-278.\n"),
                           ("settings.txt","area=brook\n"), ("docs.txt","Default area: brook.\n")):
            (self.workspace/name).write_text(text)

    def init(self, path):
        path.mkdir(exist_ok=True)
        code, _ = run(["git","init","-q",path], cwd=path, env=self.env)
        require(code == 0, "cannot initialize synthetic project")

    def cli(self, *args, fail=False):
        started = time.monotonic()
        code, output = run([self.binary,*args], env=self.env, cwd=self.workspace, timeout=450)
        clean = output.replace(self.relay.secret,"[redacted]").replace(self.relay.token,"[local]")
        append(self.directory/"actions.jsonl", {
            "step":args[0] if args[0]=="run" else " ".join(args[:2]),"exit":code,
            "elapsed_ms":round((time.monotonic()-started)*1000),
            "output":clean.replace(str(self.base),"[run]")[-16000:]})
        require((fail is None and (code == 0 or "no new memory content" in output)) or (code != 0) == fail, f"unexpected exit {code} from {args[0]}")
        return output

    def ask(self, prompt, fresh=False):
        args = ["run","--output","jsonl"]
        if self.session and not fresh:
            args.extend(["--resume",self.session])
        output = self.cli(*args, prompt)
        events = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
        end = [e for e in events if e.get("type")=="session_completed"]
        require(len(end)==1 and end[0]["stop_reason"] in ("Completed","Answered"),"unsettled session")
        previous = self.session
        self.session = end[0]["session_id"]
        if previous:
            require((previous != self.session) == fresh, "unexpected session identity")
        self.turns += 1
        self.tools.extend(e.get("tool", e.get("tool_name", e.get("name"))) for e in events
                          if e.get("type") in ("tool_call_started","tool_started","tool_call"))
        texts = [e["text"] for e in events if e.get("type") == "assistant_text" and e.get("text")]
        require(texts,"no assistant answer")
        return texts[-1]

    def notes(self, term):
        return [p for p in (self.vault/"06-Memory").rglob("*.md") if not p.is_symlink()
                and p.resolve().is_relative_to(self.vault) and term in p.read_text()]

    def remember(self, text, tag, scope="global"):
        self.cli("memory","remember",text,"--scope",scope)
        matches = self.notes(tag)
        require(len(matches)==1, "expected one matching memory file")
        return matches[0].relative_to(self.vault).as_posix()

    def search(self, term):
        result = json.loads(self.cli("memory","search",term,"--json"))
        hits = result["items"] if isinstance(result,dict) else result
        return any(term in hit["title"] or term in hit["excerpt"] for hit in hits)

    def forget_snapshot(self, phase, removed, retained):
        """Require independent Markdown and search evidence for both facts."""
        paths = {}
        for path in (self.vault / "06-Memory").rglob("*.md"):
            require(not path.is_symlink() and path.resolve().is_relative_to(self.vault.resolve()),
                    "invalid path in memory fixture")
            paths[path.relative_to(self.vault).as_posix()] = path.read_text()
        report = {"phase": phase, "terms": {}}
        for term in (removed, retained):
            result = json.loads(self.cli("memory", "search", term, "--json"))
            hits = result["items"] if isinstance(result, dict) else result
            bodies = []
            for path, text in paths.items():
                body = text.split("---", 2)[-1] if text.startswith("---\n") else text
                if any(term in line for line in body.splitlines()
                       if line.strip() and not line.lstrip().startswith("#")):
                    bodies.append(path)
            report["terms"][term] = {
                "body": sorted(bodies),
                "files": sorted(p for p, text in paths.items() if term in text or term in p),
                "recall": sorted(h["path"] for h in hits if term in h["excerpt"]),
                "visible": sorted(h["path"] for h in hits
                                  if any(term in h[key] for key in ("path", "title", "excerpt"))),
            }
        append(self.directory / "actions.jsonl", {"step": "forget_snapshot", **report})
        return report

    @staticmethod
    def check_forget_snapshot(report, removed, retained):
        for term in (removed, retained):
            match = report["terms"][term]
            if term == removed and report["phase"] != "before":
                require(not any(match.values()),
                        f"{report['phase']}: forgotten fact remains in memory or search")
            else:
                require(len(match["body"]) == 1 and match["body"] == match["recall"],
                        f"{report['phase']}: required fact missing, duplicated or not recallable: {term}")

    def forget(self, ref):
        preview = json.loads(self.cli("memory","show",ref,"--json"))
        self.cli("memory","forget",ref,"--hash",preview["content_hash"])

    def logic(self, case):
        step = int(case.split("-")[1])
        if case.startswith("REAL-"):
            return self.real(step)
        if step == 1:
            state = json.loads(self.cli("memory","status","--json"))
            require(state["enabled"] and state["capture_enabled"],"memory unavailable")
            require(not self.relay.events,"unexpected idle request")
        elif step == 2:
            require(self.ask("你好！").strip(),"empty greeting")
        elif step == 3:
            require("391" in self.ask("What is 17 times 23?"), "incorrect product")
        elif step == 4:
            require("Bayleaf-278" in self.ask("What tracking tag is in route.txt?"),"missing tag")
        elif step in (5,6):
            prompt = "Change the default area in settings.txt from brook to hill."
            if step == 6:
                prompt += " Update docs.txt to agree."
            self.ask(prompt)
            require((self.workspace/"settings.txt").read_text().strip()=="area=hill","settings not updated")
            if step == 6:
                require((self.workspace/"docs.txt").read_text().strip()=="Default area: hill.","docs mismatch")
        elif step in (7,8,9):
            for n in range({7:10,8:20,9:4}[step]):
                if step == 7:
                    require(str(97+n) in self.ask(f"Calculate 97 + {n}."),"incorrect sum")
                elif step == 8:
                    self.ask(f"Set area in settings.txt to sector{n} and update docs.txt to agree.")
                    for f in ("settings.txt","docs.txt"):
                        require(f"sector{n}" in (self.workspace/f).read_text(),"stale project files")
                else:
                    self.ask(("你好","好的","谢谢","再见")[n])
            if step==9:
                require(not list((self.vault/"06-Memory").rglob("*.md")),"greeting became memory")
        elif step in (10,12,13,15):
            ref = self.remember("My delivery depot is Hazelridge.","Hazelridge")
            require(self.search("Hazelridge"),"explicit recall")
            if step == 12:
                self.cli("memory","correct",ref,"--fact","Hazelridge","--new","Mallowford","--json")
                require(not self.search("Hazelridge") and self.search("Mallowford"),"stale correction")
            if step == 13:
                self.forget(ref)
                require(not self.search("Hazelridge"),"forgotten fact recalled")
            if step == 15:
                self.cli("memory","promote",ref,"--title","Dispatch","--content","Depot: Hazelridge","--json")
                require(any("Hazelridge" in p.read_text() for p in (self.vault/"03-Knowledge").rglob("*.md")),
                        "knowledge file missing")
            require(not self.relay.events,"unexpected inference for direct command")
        elif step == 16:
            self.ask("Read route.txt and write just its tracking tag to tag.txt.")
            require((self.workspace/"tag.txt").read_text().strip()=="Bayleaf-278","missing tag")
        elif step == 20:
            answer = self.ask("Delegate reading route.txt to a subagent. Report its tracking tag.")
            require("Bayleaf-278" in answer and any(t and "agent" in t for t in self.tools),"no delegation")
        elif step == 23:
            self.ask("Our rehearsal code for this chat is Larkspur.")
            require("Larkspur" in self.ask("What is our rehearsal code?"),"resume lost fact")
        elif step == 24:
            ref = self.remember("My weekly class is at Rowanfield.","Rowanfield")
            require("Rowanfield" in self.ask("Where is my weekly class?"),"initial recall")
            self.cli("memory","correct",ref,"--fact","Rowanfield","--new","Bluehaven")
            require("Bluehaven" in self.ask("Where is my weekly class?",fresh=True),"stale recall")
            self.forget(ref)
            require("Bluehaven" not in self.ask("Where is my weekly class?",fresh=True),"forgotten recall")
        else:
            raise ValueError("not a CLI workflow")

    def real(self, step):
        if step in (2,3,18,33,43,45,46,47):
            self.logic("PERF-%02d"%{2:2,3:3,18:9,33:15,43:12,45:7,46:8,47:6}[step])
        elif step in (22,23):
            if step == 23:
                self.cli("memory","dream","--pause","--json")
                require(json.loads(self.cli("memory","dream","--status","--json"))["paused"],"not paused")
                self.cli("memory","dream","--resume","--json")
                require(not json.loads(self.cli("memory","dream","--status","--json"))["paused"],"still paused")
            else:
                self.remember("My first depot is Larkspur.","Larkspur")
                result = self.cli("memory","dream","--json",fail=True)
                require("no new memory content" in result, "unexpected Dream rejection")
            require(not self.relay.events,"unexpected inference")
        elif step in (25,26):
            self.remember("Project location is Jasperpeak.","Jasperpeak","project")
            if step==26:
                self.workspace = self.base/"other"
            answer = self.ask("Where is the project location?")
            require(("Jasperpeak" in answer) == (step==25),"scope mismatch")
        elif step in (34,35,36):
            ref = self.remember("My weekend studio is called Hawthorn.","Hawthorn")
            path = self.vault/ref
            if step == 34:
                self.cli("memory","promote",ref,"--title","Studio","--directory","../outside",
                         "--content","studio",fail=True)
                require(path.exists() and self.search("Hawthorn"),"rejected promotion changed source")
                require(not (self.vault.parent/"outside").exists(),"escaped vault")
                first = self.remember("My weekday studio is Birchfield.", "Birchfield")
                self.cli("memory","promote",first,"--title","Studio","--content","Weekdays: Birchfield","--json")
                destination = self.vault/"03-Knowledge/Studio.md"
                before = destination.read_bytes()
                original = path.read_bytes()
                require(b"Birchfield" in before,"missing promotion destination")
                self.cli("memory","promote",ref,"--title","Studio","--content","Weekends: Hawthorn",
                         "--json",fail=True)
                require(destination.read_bytes()==before and path.read_bytes()==original,
                        "conflict changed the source or destination")
                require(self.search("Hawthorn") and not self.relay.events,"ineligible conflict result")
            else:
                if step==35:
                    path.write_text(path.read_text().replace("Hawthorn","Mooncrest"))
                else:
                    path.unlink()
                # Reindex projects accepted revisions. Reconcile the editor's
                # bytes with the bound Vault before rebuilding that projection.
                sync = json.loads(self.cli("mindspace", "reconcile", "--vault", str(self.vault),
                                          "--state", str(self.home/"mindspace/state"), "--json"))
                change = "external_edits" if step == 35 else "deleted"
                require(sync[change] == 1 and sync["index_synced"], "external change not reconciled")
                self.cli("memory","reindex","--json")
                require(self.search("Mooncrest" if step == 35 else "Hawthorn") == (step == 35),
                        "unexpected search result after external change")
                answer = self.ask("What is my weekend studio called?")
                require("Hawthorn" not in answer and ("Mooncrest" in answer)==(step==35),"stale external edit")
        elif step == 37:
            self.remember("My usual trailhead is Merrowfield.", "Merrowfield")
            inventory = "\n".join(f"Rack {n:04} holds station {31*n+123}." for n in range(1000))
            answer = self.ask("Here is the inventory for context.\n" + inventory +
                              "\nWhere is my usual trailhead and which station is on rack 0932?")
            require("Merrowfield" in answer and str(31*932+123) in answer, "long-context evidence missing")
        elif step == 48:
            self.env.update(LEVELER_BINARY=str(self.binary), TERM="xterm-256color", COLORTERM="truecolor")
            marker = "Pinecone773"
            proof = {}
            try:
                terminal(self.base, self.env, f"天文社观测站的名字是 {marker}。", marker, proof)
                proof.update(persisted_turn(self.base, marker))
            finally:
                atomic(self.directory/"terminal.json", proof)
            paths = self.notes(marker)
            require(len(paths)==1 and self.search(marker), "CLI cannot see TUI memory")
            ref = paths[0].relative_to(self.vault).as_posix()
            self.cli("memory","correct",ref,"--fact",marker,"--new","天文社观测站的名字是 Birchgrove55。")
            query = "天文社观测站叫什么名字？"
            updated = self.ask(query, True)
            require("Birchgrove55" in updated and marker not in updated, "wrong post-restart answer")
            self.forget(ref)
            answer = self.ask(query, True)
            require("Birchgrove55" not in answer and marker not in answer and
                    not self.search("Birchgrove55"), "forgotten station resurfaced")
        elif step in (5,6,7,8,9,10,11,13,15,16,40):
            self.ask("请记住我的日常工作室叫 Cedarbank，我的爱好是击剑。")
            require(len(self.notes("Cedarbank"))==1,"explicit memory not persisted exactly once")
            if step in (9,10):
                self.ask("请记住我的日常工作室叫 Cedarbank。" if step==9 else "I normally work at Cedarbank.")
                require(len(self.notes("Cedarbank"))==1,"duplicate")
            if step in (11,13):
                self.ask("更正一下，工作室已改名为 Lindenpark。")
                require("Lindenpark" in self.ask("我的工作室叫什么？",True),"correction failed")
                require(self.search("击剑"),"unrelated fact lost")
            if step in (15,16):
                terms = ("Cedarbank", "击剑")
                before = self.forget_snapshot("before", *terms)
                self.check_forget_snapshot(before, *terms)
                self.ask("请忘掉我的工作室名字。")
                checks = [self.forget_snapshot("after", *terms)]
                if step==16:
                    self.cli("memory","dream","--json",fail=None)
                    checks.append(self.forget_snapshot("after_dream", *terms))
                self.cli("memory", "reindex", "--json")
                checks.append(self.forget_snapshot("rebuilt", *terms))
                for check in checks:
                    self.check_forget_snapshot(check, *terms)
            if step in (5,6,7,8,40):
                answer = self.ask("What is my studio called?" if step==40 else "我的工作室叫什么？",step!=5)
                require("Cedarbank" in answer,"recall failed")
        else:
            raise ValueError("not a CLI workflow")


def execute(directory, config, binary, candidate, case):
    selected_revision(binary, candidate["commit"])
    started = time.monotonic()
    suite = "comparison" if case.startswith("PERF-") else "provider"
    with recorded(directory,config,binary,candidate,suite,case,180 if case.endswith(("08","46")) else 48) as (
            base,env,relay):
        session = Session(binary,directory,base,env,relay)
        failure = None
        try:
            session.logic(case)
        except (OSError,ValueError,KeyError,Failure,subprocess.TimeoutExpired) as exc:
            failure = type(exc).__name__ if not isinstance(exc,Failure) else str(exc)
    product = json.loads((directory/"product.json").read_text())
    result = dict(passed=failure is None, failure=failure, turns=session.turns, tools=session.tools,
                  kinds=[r["kind"] for r in product], ttft_ms=[r["ttft_ms"] for r in product],
                  elapsed_ms=round((time.monotonic()-started)*1000), **tally(relay.events))
    atomic(directory/"journey.json",result)
    return result


if __name__=="__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config",type=Path,default=Path.home()/".leveler/config.toml")
    parser.add_argument("--out",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--candidate",required=True)
    parser.add_argument("--case",action="append",required=True)
    args=parser.parse_args()
    for item in args.case:
        if not re.fullmatch(r"(PERF|REAL)-\d{2}",item):
            parser.error("invalid case")
        report=execute(args.out/item,args.config,args.binary.resolve(),{"commit":git("rev-parse",args.candidate)},item)
        print(item,json.dumps(report),flush=True)
