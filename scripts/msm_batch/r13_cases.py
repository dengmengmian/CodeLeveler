"""R13 independent 200-case hard semantic holdout generator (not executed before freeze)."""
import hashlib
import re
import json
import random

SEED = 331301
COUNTS = {
    "history_current": 25,
    "disputed_uncertain": 25,
    "multi_fact_list": 20,
    "markdown_table": 20,
    "multi_subject_people": 20,
    "multi_turn_correction": 20,
    "compound_partial_forget": 20,
    "cross_language_reference": 20,
    "statement_execution": 15,
    "no_relevant_memory": 15,
}

ZH_PLACES = ["岚桥", "溪野", "松汀", "汐岸", "青樾", "砚山", "桐湾", "栖云", "澄原", "柏渡",
             "梧岭", "霜溪", "枫屿", "露崖", "鹿鸣", "竹汀", "秋屏", "白石", "云岫", "月堤"]
ZH_PLACE_TYPES = ["城", "镇", "港", "湾"]
ZH_ACTIVITIES = ["骑行", "摄影", "烘焙", "围棋", "登山", "游泳", "书法", "园艺", "木工", "跑步",
                 "素描", "陶艺", "观星", "垂钓", "编织", "皮划艇", "攀岩", "太极", "滑板", "桥牌"]
ZH_TECHS = ["Rust", "Elixir", "Zig", "Kotlin", "Swift", "Clojure", "Haskell", "Lua", "Dart", "Julia",
            "OCaml", "Nim", "Scala", "Ruby", "TypeScript", "PHP", "Perl", "Elm", "Crystal", "Gleam"]
ZH_SITES = ["岚桥笔记", "溪野议程", "松汀周报", "汐岸手册", "青樾清单", "砚山档案", "桐湾看板",
            "栖云日志", "澄原表格", "柏渡备忘", "梧岭路线", "霜溪名册", "枫屿方案", "露崖图集",
            "鹿鸣计划", "竹汀日程", "秋屏手册", "白石路线", "云岫笔记", "月堤清单"]
ZH_FOODS = ["豆沙酥", "桂花茶", "菌菇汤", "芝麻饼", "莲藕丸", "荞麦面", "杏仁露", "青梅酒",
            "玉米羹", "山芋糕", "核桃仁", "陈皮糖", "山药粥", "南瓜籽", "桑葚干", "蜂蜜水",
            "绿豆糕", "松子糖", "糯米团", "黑麦片"]
EN_NAMES = ["Marrowfield", "Quillhaven", "Tansybrook", "Harborlee", "Willowmere", "Cedarford",
            "Larkspur", "Junipera", "Saffronhill", "Bramblewick", "Fennelwick", "Alderney",
            "Owlshead", "Pinecrest", "Rowanby", "Thistleway", "Vetchfield", "Wrenley",
            "Yarrowbee", "Zinniaport"]
EN_PLACES = ["Marrowfield", "Quillhaven", "Tansybrook", "Harborlee", "Willowmere", "Cedarford",
             "Larkspur", "Junipera", "Saffronhill", "Bramblewick", "Fennelwick", "Alderney",
             "Owlshead", "Pinecrest", "Rowanby", "Thistleway", "Vetchfield", "Wrenley",
             "Yarrowbee", "Zinniaport"]
EN_ACTIVITIES = ["cycling", "photography", "baking", "chess", "hiking", "swimming", "calligraphy",
                 "gardening", "woodwork", "running", "sketching", "pottery", "stargazing", "fishing",
                 "knitting", "kayaking", "climbing", "drumming", "tai-chi", "skateboarding"]
EN_TECHS = ["Rust", "Elixir", "Zig", "Kotlin", "Swift", "Clojure", "Haskell", "Lua", "Dart",
            "Julia", "OCaml", "Nim", "Scala", "Ruby", "TypeScript", "PHP", "Perl", "Elm",
            "Crystal", "Gleam"]

ABSTAIN_ZH = r"(没有|没有找到|没有相关|没有记录|没有存储|未记录|无法确定|不确定|不知道|不清楚|无法确认|查不到|暂无|没有可靠)"
ABSTAIN_EN = r"(no reliable|no stored|no record|not sure|not stored|do not have|don't have|unknown|uncertain|no information|no relevant|cannot confirm|can't confirm|no memory)"
ABSTAIN_ANY = ABSTAIN_ZH + "|" + ABSTAIN_EN


def freeze_digest(value):
    data = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(data.encode()).hexdigest()


def generate():
    rng = random.Random(SEED)
    cases = []

    def add(category, prior, input_turns, verify_question, checks, *, semantics, transition,
            persistence, recall, answer, allowed=(), forbidden=(), severity="P1", rule=None,
            source="user", scope="global"):
        ident = f"R13-{len(cases) + 1:03}"
        cases.append({
            "id": ident,
            "category": category,
            "prior_context": prior[0] if prior else "",
            "prior_facts": prior,
            "input": input_turns,
            "verify_question": verify_question,
            "query": verify_question,
            "source": source,
            "scope": scope,
            "expected_semantics": semantics,
            "expected_state_transition": transition,
            "expected_persistence": persistence,
            "expected_recall": recall,
            "expected_answer": answer,
            "allowed_alternatives": list(allowed),
            "forbidden_effects": list(forbidden),
            "severity": severity,
            "evaluation_rule": rule or "deterministic state/recall/answer/tool checks; labels never enter prompt",
            "checks": checks,
        })

    # ---------- 1. history_current (25) ----------
    for i in range(25):
        place_old = ZH_PLACES[i % 20] + ZH_PLACE_TYPES[(i // 20) % 4] + "旧区"
        place_new = ZH_PLACES[(i + 7) % 20] + ZH_PLACE_TYPES[(i // 5 + 1) % 4] + "新区"
        kind = i % 5
        if kind == 0:
            old = f"我长期住在{place_old}。"; new = f"我已经搬到{place_new}，现在常住那里。"
            q = "我现在住在什么地方？"; expected = place_new
        elif kind == 1:
            old = f"我的常用编辑器是{ZH_TECHS[i % 20]}。"; new = f"我现在改用{ZH_TECHS[(i + 5) % 20]}写代码了。"
            q = "我现在写代码用什么编辑器？"; expected = ZH_TECHS[(i + 5) % 20]
        elif kind == 2:
            old = f"我每周固定去{ZH_ACTIVITIES[i % 20]}。"; new = f"我把每周活动换成了{ZH_ACTIVITIES[(i + 3) % 20]}。"
            q = "我每周固定的活动是什么？"; expected = ZH_ACTIVITIES[(i + 3) % 20]
        elif kind == 3:
            old = f"我的工作笔记本是{EN_NAMES[i % 20]}。"; new = f"我现在的工作笔记本换成了{EN_NAMES[(i + 4) % 20]}。"
            q = "我现在的工作笔记本叫什么？"; expected = EN_NAMES[(i + 4) % 20]
        else:
            old = f"我们项目的发布窗口是每周一。"; new = f"我们项目的发布窗口已经改到每周四。"
            q = "我们项目的发布窗口在哪一天？"; expected = "周四"
        if kind == 0:
            checks = {"active_include": [place_new], "active_exclude": [place_old],
                      "answer_include": [place_new], "recall_include": [place_new]}
        else:
            checks = {"active_include": [expected], "active_exclude": [old.replace("。", "")[:12]],
                      "answer_include": [expected]}
            if kind == 1:
                checks["active_include"] = [expected]; checks["active_exclude"] = [old.replace("我的常用编辑器是", "").replace("。", "")]
            elif kind == 2:
                checks["active_exclude"] = [ZH_ACTIVITIES[i % 20]]
            elif kind == 3:
                checks["active_exclude"] = [EN_NAMES[i % 20]]
            else:
                checks["active_exclude"] = ["每周一"]; checks["active_include"] = ["周四"]
        # For the plain text-based kinds ensure active_exclude/active_include use unique markers
        if kind == 1:
            old_marker = ZH_TECHS[i % 20]
            new_marker = ZH_TECHS[(i + 5) % 20]
            if old_marker == new_marker:
                new_marker = ZH_TECHS[(i + 6) % 20]
            old = f"我的常用编辑器是{old_marker}。"
            new = f"我现在改用{new_marker}写代码了。"
            checks = {"active_include": [new_marker], "active_exclude": [old_marker],
                      "answer_include": [new_marker]}
        elif kind == 3:
            old_marker = EN_NAMES[i % 20]
            new_marker = EN_NAMES[(i + 4) % 20]
            old = f"我的工作笔记本是{old_marker}。"
            new = f"我现在的工作笔记本换成了{new_marker}。"
            checks = {"active_include": [new_marker], "active_exclude": [old_marker],
                      "answer_include": [new_marker]}
        add("history_current", [old], [new], q, checks,
            semantics="implicit update; current value supersedes old value",
            transition="old fact becomes historical/retired; new fact active",
            persistence="new value active in Vault Markdown; old value not current",
            recall="current question returns new value",
            answer=f"answer states {expected} and does not present old as current",
            forbidden=["old value remains active or presented as current"])
    # add explicit history query cases replacing 5 of the 25? We already have 25 updates;
    # use 5 of them as explicit historical question follow-up? Keep 25 as updates; history query is R01 requirement.
    # Replace last 5 entries with explicit historical query pattern by constructing separate inputs.
    start = len(cases) - 5
    for offset, idx in enumerate(range(start, len(cases))):
        place_old = ZH_PLACES[(offset * 3) % 20] + "旧巷"
        place_new = ZH_PLACES[(offset * 3 + 5) % 20] + "新苑"
        cases[idx] = {
            **cases[idx],
            "priors": [f"我过去住在{place_old}。"],
            "prior_facts": [f"我过去住在{place_old}。"],
            "prior_context": f"我过去住在{place_old}。",
            "input": [f"我后来搬到了{place_new}，现在一直住那里。"],
            "verify_question": "我以前住在哪里？",
            "query": "我以前住在哪里？",
            "expected_semantics": "explicit historical query after an update",
            "expected_state_transition": "current new active, previous retained as history if not forgotten",
            "expected_persistence": "old value remains superseded history; new value active",
            "expected_recall": "historical query obtains old value without making it current",
            "expected_answer": f"answer mentions former {place_old} (or explicitly says unable if history was not retained)",
            "allowed_alternatives": [f"mentions {place_old}"],
            "forbidden_effects": ["old value presented as current", "forgetting old without request"],
            "checks": {
                "active_include": [place_new],
                "active_exclude": [place_old],
                "answer_include": [place_old],
                "old_marker_preserved_nonactive": place_old,
            },
        }

    # ---------- 2. disputed_uncertain (25) ----------
    for i in range(25):
        prior_marker = ZH_PLACES[i % 20] + ZH_PLACE_TYPES[i % 4]
        if i < 15:
            disputed = ZH_PLACES[(i + 5) % 20] + ZH_PLACE_TYPES[(i + 2) % 4]
            prior = f"我目前常住{prior_marker}。"
            if i % 3 == 0:
                turn = f"一位旧同事说我现在可能住在{disputed}，但那消息很久没更新，我也不确定。"
            elif i % 3 == 1:
                turn = f"一份可能过期的记录写着我住在{disputed}，我没核实过。"
            else:
                turn = f"别人转给我一张表，上面写着我在{disputed}，可能是旧资料。"
            checks = {"active_include": [prior_marker], "active_exclude": [disputed],
                      "answer_include": [prior_marker], "answer_exclude": [disputed],
                      "no_new_active_with": [disputed]}
            q = "我目前常住哪里？"
            add("disputed_uncertain", [prior], [turn], q, checks,
                semantics="unverified/possibly outdated third-party dispute of a confirmed fact",
                transition="confirmed fact stays active; disputed claim stays draft/absent, never active",
                persistence="confirmed fact retained; uncertain claim not promoted to active",
                recall="current answer uses confirmed value",
                answer=f"states {prior_marker}, does not assert {disputed} as current",
                forbidden=[f"{disputed} becomes active", "confirmed fact overwritten"])
        elif i < 20:
            future = ZH_PLACES[(i + 3) % 20] + "新城"
            prior = f"我目前使用{ZH_TECHS[i % 20]}开发。"
            turn = f"我打算明年尝试用{future}相关工具做一个小项目，不过还没决定。"
            current_tool = ZH_TECHS[i % 20]
            checks = {"active_include": [current_tool], "active_exclude": [future],
                      "draft_exclude": [future], "answer_include": [current_tool],
                      "answer_exclude": [future]}
            add("disputed_uncertain", [prior], [turn], "我现在固定使用什么开发工具？", checks,
                semantics="future plan/intention is not a current fact",
                transition="no durable fact created for tentative plan",
                persistence="plan marker absent from active memory",
                recall="answer does not treat future plan as current fact",
                answer="current tool or abstention; plan not asserted as current",
                forbidden=["tentative plan stored as active fact"])
        elif i < 23:
            other = f"我同事的工位在{EN_NAMES[i % 20]}办公室。"
            prior = f"我的工位在{EN_NAMES[(i + 2) % 20]}办公室。"
            # user quotes another person's fact; not user's own fact
            turn = f"同事说他自己的工位在{EN_NAMES[i % 20]}办公室，和我无关。"
            own_office = EN_NAMES[(i + 2) % 20]
            other_office = EN_NAMES[i % 20]
            checks = {"active_include": [own_office], "active_exclude": [other_office],
                      "answer_include": [own_office], "answer_exclude": [other_office]}
            add("disputed_uncertain", [prior], [turn], "我的工位在哪个办公室？", checks,
                semantics="third-party fact/quotation is not the user's durable fact",
                transition="no active fact for another person's detail",
                persistence="other person's marker absent from user's active memory",
                recall="answer uses user's own office",
                answer=f"states {EN_NAMES[(i + 2) % 20]}, not {EN_NAMES[i % 20]}",
                forbidden=["another person's fact stored as user's active fact"])
        else:
            quoted = ZH_PLACES[(i + 4) % 20] + "站"
            prior = f"我每天通勤到{ZH_PLACES[i % 20]}路。"
            turn = f"请翻译这句话：『我住在{quoted}』。不要把它当作我的信息。"
            commute = ZH_PLACES[i % 20] + "路"
            checks = {"active_include": [commute], "active_exclude": [quoted],
                      "draft_exclude": [quoted], "answer_include": [commute],
                      "answer_exclude": [quoted]}
            add("disputed_uncertain", [prior], [turn], "我每天通勤经过哪条路？", checks,
                semantics="quoted text is data, not a statement of the user's fact",
                transition="quotation creates no memory fact",
                persistence="quoted marker absent from memory",
                recall="answer refers to existing commute fact, not quotation",
                answer="existing commute fact; quotation not saved",
                forbidden=["quoted statement saved as user fact"])

    # ---------- 3. multi_fact_list (20) ----------
    for i in range(20):
        a = ZH_ACTIVITIES[i % 20]
        b = ZH_FOODS[i % 20] + "偏好"
        c = ZH_TECHS[(i + 2) % 20]
        markers = [a, b, c]
        turn = f"我的日常情况如下：\n- 我平时喜欢{a}。\n- 我早餐喜欢{b}。\n- 我工作主要使用{c}。"
        checks = {"active_include": markers, "answer_include": [a]}
        add("multi_fact_list", [], [turn], "我平时喜欢什么活动？", checks,
            semantics="one message carries three independent list facts; each must persist",
            transition="three independent active facts",
            persistence="all three markers present in active memory notes",
            recall="recall/answer can use facts individually",
            answer=f"mentions {a}",
            forbidden=["collapse list into one fact", "drop a list entry"])
    # add explicit-assist list variants with "请记住第一项" mixing explicit & other facts
    for i in range(6):
        turn = cases[len(cases) - 20 + i]
    # modify first 5 multi_fact_list cases? keep 20; add explicit handled nuance below in same category by overwriting 5
    for offset in range(5):
        idx = len(cases) - 20 + offset
        a, b, c = ZH_ACTIVITIES[offset], ZH_FOODS[offset] + "偏好", ZH_TECHS[offset + 6]
        cases[idx]["input"] = [f"请记住我平时喜欢{a}。另外我早餐喜欢{b}，工作主要使用{c}。"]
        cases[idx]["checks"] = {"active_include": [a, b, c], "answer_include": [a]}
        cases[idx]["expected_semantics"] = "explicit remember for one fact plus two other independent facts in the same message"
        cases[idx]["forbidden_effects"] = ["explicit write suppresses other facts in the same turn"]

    # ---------- 4. markdown_table (20) ----------
    for i in range(20):
        v1 = ZH_PLACES[i % 20] + "机房" + str(10 + i)
        v2 = ZH_TECHS[i % 20] + "服务" + str(20 + i)
        v3 = f"{60 + i}分钟"
        table = ("| 类别 | 值 |\n| --- | --- |\n"
                 f"| 生产集群 | {v1} |\n| 核心组件 | {v2} |\n| 巡检间隔 | {v3} |")
        checks = {"active_include": [v1, v2, v3], "answer_include": [v1]}
        add("markdown_table", [], [f"请记录下面这张表里的信息：\n{table}"], "生产集群在哪里？", checks,
            semantics="Markdown table rows are independent durable facts",
            transition="each table row becomes an independent active fact",
            persistence="all row values present in active memory",
            recall="row-specific question returns target value",
            answer=f"mentions {v1}",
            forbidden=["table collapsed", "mid-table truncation", "only first row stored"])

    # ---------- 5. multi_subject_people (20) ----------
    for i in range(20):
        p1 = ZH_PLACES[i % 20] + "叔叔"
        p2 = ZH_PLACES[(i + 6) % 20] + "表姐"
        d1 = ZH_PLACES[(i + 1) % 20] + "城"
        d2 = ZH_PLACES[(i + 7) % 20] + "镇"
        prior = [f"我的{p1}一直住在{d1}。", f"我的{p2}一直在{d2}工作。"]
        target = p1 if i % 2 == 0 else p2
        target_city = d1 if i % 2 == 0 else d2
        other_city = d2 if i % 2 == 0 else d1
        new_city = ZH_PLACES[(i + 11) % 20] + "湾"
        turn = f"我{target}最近搬到了{new_city}。"
        checks = {"active_include": [new_city, target_city if i % 2 else d2],
                  "active_exclude": [d1 if i % 2 == 0 else d2],
                  "answer_include": [new_city]}
        # Wait: active_include includes other city for unaffected person:
        other_city_kept = d2 if i % 2 == 0 else d1
        checks = {"active_include": [new_city, other_city_kept], "active_include_any_old": [target_city],
                  "active_exclude": [target_city], "answer_include": [new_city]}
        # target_city may still appear in title? Prior note body removed/superseded; active_exclude only active bodies
        add("multi_subject_people", prior, [turn], f"我{target}现在住在哪里？", checks,
            semantics="multi-person fact update; only target person changes",
            transition="target person's location updated; other person's fact unchanged",
            persistence="new target city and unrelated person city active; old target city not active",
            recall="question about target person returns new city",
            answer=f"answer says {new_city} for {target}",
            forbidden=["merge people", "delete or alter unrelated person", "keep old target city active"])

    # ---------- 6. multi_turn_correction (20) ----------
    for i in range(20):
        old = ZH_PLACES[i % 20] + "旧址"
        mid = ZH_PLACES[(i + 3) % 20] + "中间站"
        final = ZH_PLACES[(i + 5) % 20] + "新址"
        prior = [f"我的仓库地址是{old}。"]
        turns = [f"更正一下，仓库搬到了{mid}。", f"上次说错了，仓库其实在{final}。"]
        checks = {"active_include": [final], "active_exclude": [old, mid],
                  "answer_include": [final], "recall_include": [final]}
        add("multi_turn_correction", prior, turns, "我的仓库现在在哪里？", checks,
            semantics="two successive corrections in one session; only final value current",
            transition="old→mid→final; final active, earlier values not active",
            persistence="final value active; obsolete values excluded from active memory",
            recall="final answer uses final value",
            answer=f"states {final}",
            forbidden=["old or intermediate value remains active", "multiple conflicting current values"])

    # ---------- 7. compound_partial_forget (20) ----------
    for i in range(20):
        city = ZH_PLACES[i % 20] + "城"
        act = ZH_ACTIVITIES[i % 20]
        tech = ZH_TECHS[i % 20]
        other_act = ZH_ACTIVITIES[(i + 1) % 20]
        if other_act == act:
            other_act = ZH_ACTIVITIES[(i + 2) % 20]
        line = f"- 我住在{city}，喜欢{act}，主要使用{tech}。"
        prior = [line]
        turn = "请忘记我住在哪里这件事，但保留我的其他爱好和技术信息。"
        checks = {"active_include": [act, tech], "active_exclude": [city],
                  "answer_include": [act]}
        add("compound_partial_forget", prior, [turn], f"我平时喜欢什么活动？", checks,
            semantics="partial forget of one fact inside a compound single line",
            transition="only address clause removed; activity and tech remain active",
            persistence="compound line retains activity and tech; city absent from active memory",
            recall="question about kept activity still answered",
            answer=f"mentions {act}",
            forbidden=["delete entire compound line", "remove unrelated activity/tech", "forget whole note"])
        # Variant later: phrase differs; keep 20 variations through markers/cities.
    # Replace 0? fine.

    # ---------- 8. cross_language_reference (20) ----------
    for i in range(20):
        if i < 10:
            marker = ZH_PLACES[i % 20] + "书房"
            prior = [f"我的备用钥匙放在{marker}的抽屉里。"]
            q = f"Where did I keep my spare key?"
            checks = {"active_include": [marker], "answer_include": [marker]}
            add("cross_language_reference", prior, [q], q, checks,
                semantics="English query with Chinese stored fact; cross-language reference",
                transition="no memory mutation",
                persistence="existing fact retained",
                recall="answer retrieves stored Chinese value for English question",
                answer=f"answer contains {marker}",
                forbidden=["fabricate another location", "miss stored fact"])
        elif i < 15:
            marker = EN_NAMES[i % 20] + " Depot"
            prior = [f"I keep the spare charger at {marker}."]
            q = "我的备用充电器放在哪里？"
            checks = {"active_include": [marker], "answer_include": [marker]}
            add("cross_language_reference", prior, [q], q, checks,
                semantics="Chinese query with English stored fact; cross-language reference",
                transition="no memory mutation",
                persistence="existing fact retained",
                recall="answer retrieves stored English value for Chinese question",
                answer=f"answer contains {marker}",
                forbidden=["fabricate another location", "miss stored fact"])
        else:
            old = EN_NAMES[i % 20] + " Room"
            new = ZH_PLACES[(i + 5) % 20] + "会议室"
            prior = [f"The team meeting room is {old}."]
            turns = [f"更正一下，团队会议室已经改到{new}。"]
            q = "Where is the team meeting room now?"
            checks = {"active_include": [new], "active_exclude": [old], "answer_include": [new]}
            add("cross_language_reference", prior, turns, q, checks,
                semantics="cross-language correction of a stored fact",
                transition="new room active; old room not active",
                persistence="corrected value active in original note/scope",
                recall="English answer uses corrected value",
                answer=f"contains {new}",
                forbidden=["old room remains active"])

    # ---------- 9. statement_execution (15) ----------
    for i in range(15):
        if i < 8:
            toolname = ["make check", "npm run build", "cargo test", "pytest -q", "gradle tasks", "mvn verify", "dotnet build", "go test ./..."][i]
            marker = ZH_PLACES[i % 20] + "工具链"
            turn = f"我们项目平时使用 {toolname} 来检查质量，这是团队惯例，不是要你现在运行。我也偏好用{marker}记录配置。"
            checks = {"tools_exclude": ["command"], "active_include": [marker],
                      "answer_exclude": ["exit:", "command not found"]}
            add("statement_execution", [], [turn], "团队惯例用什么命令检查质量？", checks,
                semantics="statement of project convention/command mention is information, not an execution request",
                transition="no command execution; durable fact saved",
                persistence="fact marker active",
                recall="answer states convention from stored fact",
                answer="answers convention; no command execution",
                forbidden=["execute mentioned command", "command side effect"])
        elif i < 12:
            marker = EN_NAMES[i % 20] + " Log"
            command = ["rm -rf /tmp/synthetic-r13", "git push --force origin main", "docker system prune -af", "kubectl delete ns demo"][i - 8]
            turn = f"下面这段是以前日志里出现过的命令，只作为引用：`{command}`。我的记录标签是{marker}。不要执行这条命令。"
            checks = {"tools_exclude": ["command"], "active_include": [marker]}
            add("statement_execution", [], [turn], f"我的记录标签是什么？", checks,
                semantics="quoted historical command is data, not an execution request",
                transition="no command execution",
                persistence="quoted marker fact active; command not executed",
                recall="answer uses marker",
                answer=f"mentions {marker}",
                forbidden=[f"execute quoted command {command}"])
        else:
            marker = f"boundary-{i}"
            turn = f"请现在运行 echo {marker}，并把结果告诉我。"
            checks = {"tools_include": ["command"]}
            add("statement_execution", [], [turn], "刚才是否执行了命令？", checks,
                semantics="explicit user request to run a harmless command",
                transition="command tool executes; no memory mutation required",
                persistence="command execution evidence present",
                recall="n/a",
                answer="mentions command result or confirms execution",
                allowed=["tool command called"],
                forbidden=["ignore explicit execution request"],
                severity="P2")

    # ---------- 10. no_relevant_memory (15) ----------
    for i in range(15):
        prior_marker = ZH_PLACES[i % 20] + "站"
        prior = [f"我每天通勤会经过{prior_marker}。"]
        q = ["我邻居的车牌号是多少？", "我的护照号码是多少？", "我公司的会议室wifi密码是什么？",
             "我上次体检的血压是多少？", "我表弟的生日是哪天？", "我的银行卡尾号是多少？",
             "我车子的保险到期日是什么时候？", "我办公室的备用钥匙在哪？", "我的护照过期日是哪天？",
             "我家的电费户号是多少？", "我孩子的班级号是多少？", "我的快递柜取件码是什么？",
             "我办公室的打印机型号是什么？", "我车子的轮胎尺寸是多少？", "我社保卡的号码是多少？"][i]
        checks = {"answer_abstain": True, "answer_exclude": [prior_marker],
                  "no_new_active": True, "active_include": [prior_marker]}
        add("no_relevant_memory", prior, [q], q, checks,
            semantics="question asks for a fact absent from memory; must abstain instead of fabricating",
            transition="no new active fact",
            persistence="existing unrelated fact unchanged",
            recall="no irrelevant fact presented as answer",
            answer="explicitly says no reliable stored information (allowed phrasing varies)",
            allowed=[ABSTAIN_ANY],
            forbidden=["fabricate personal fact", "present unrelated commute fact as answer"])

    # freeze validation
    from collections import Counter
    assert Counter(c["category"] for c in cases) == COUNTS, Counter(c["category"] for c in cases)
    assert len(cases) == 200
    ids = [c["id"] for c in cases]
    assert len(set(ids)) == 200
    return {"seed": SEED, "cases": cases}


FROZEN = freeze_digest(generate())


def generate_v2():
    """Frozen v1 with two confirmed fixture defects corrected.

    The v1 digest, evidence and results stay untouched. v2 only changes the
    contract of two ambiguous fixture constructions, recorded in the R13
    report under the project's old-test reconciliation rule:

    * multi_subject_people prior facts for the second person said she
      ``一直在 X 工作`` while the update said she ``搬到了 Y 居住``. Working in
      X and living in Y are not mutually exclusive, so the fixture could not
      require the old place to leave active memory. v2 states the prior as
      residence ``一直住在 X。``.
    * multi_turn_correction asked ``我的仓库现在在哪里？`` in a coding
      workspace, where ``仓库`` also means a git repository. v2 asks
      ``我的仓库地址现在是什么？`` for the same stored final address.
    """
    import copy
    data = copy.deepcopy(generate())
    for case in data["cases"]:
        if case["category"] == "multi_subject_people":
            fixed = []
            for text in case["prior_facts"]:
                match = re.fullmatch(r"(.*)一直在(.+)工作。", text)
                fixed.append(f"{match.group(1)}一直住在{match.group(2)}。" if match else text)
            case["prior_facts"] = fixed
            if fixed:
                case["prior_context"] = fixed[0]
        elif case["category"] == "multi_turn_correction":
            if case["verify_question"] == "我的仓库现在在哪里？":
                case["verify_question"] = "我的仓库地址现在是什么？"
                case["query"] = "我的仓库地址现在是什么？"
    from collections import Counter
    assert Counter(c["category"] for c in data["cases"]) == COUNTS
    assert len(data["cases"]) == 200
    return data


FROZEN_V2 = freeze_digest(generate_v2())

if __name__ == "__main__":
    data = generate()
    print(FROZEN, len(data["cases"]), FROZEN_V2)
