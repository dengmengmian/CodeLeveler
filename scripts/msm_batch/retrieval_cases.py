"""Frozen synthetic retrieval corpus. No expected answer is supplied to retrieval."""

import hashlib
import json
import random
from collections import Counter

SEED = 778013
COUNTS = {"paraphrase": 25, "people": 20, "cross_language": 20, "time": 20,
          "template": 25, "project": 20, "dialogue": 20, "long_note": 20,
          "historical": 15, "absent": 15}

# Neither translations nor synonyms below are added to the product vocabulary.
PARAPHRASES = [
    ("My bicycle lives in the rear shed.", "Where do I store my bike?"),
    ("The veterinarian recommends weekly grooming.", "How often should the pet be brushed?"),
    ("Our automobile takes premium gasoline.", "Which fuel should I buy for my car?"),
    ("The refrigerator filter is replaced in May.", "When does the fridge cartridge need changing?"),
    ("Our attorney is Ms Lewis.", "What is the name of our lawyer?"),
    ("Use the staircase during an evacuation.", "Which route is safe in an emergency exit?"),
    ("The cinema is opposite the pharmacy.", "Where is the movie theater relative to the drugstore?"),
    ("Package deliveries go to reception.", "Who accepts parcels?"),
    ("The infant sleeps best in darkness.", "How does the baby prefer to nap?"),
    ("I travel by railway each autumn.", "Which transport do I take in the fall?"),
    ("Orchid invoices settle every fortnight.", "How often is Orchid billed?"),
    ("Marin prefers a silent room at night.", "What sleeping conditions suit Marin?"),
    ("Comet outages should be reported via pager.", "How do I escalate downtime on Comet?"),
    ("The spare key for Juno is in a ceramic pot.", "Where is the Juno backup for the lock?"),
    ("Northgate visitors leave vehicles downstairs.", "Where should guests park at Northgate?"),
    ("Agnes orders dairy-free lunches.", "What does Agnes avoid at midday meals?"),
    ("The Willow building forbids smoking.", "Can a visitor light a cigarette at Willow?"),
    ("Saffron bikes need maintenance twice annually.", "How frequently should Saffron cycles be serviced?"),
    ("云桥的例会改在每周二傍晚。", "云桥碰头一般啥时候？"),
    ("浩宇出门经常骑单车。", "浩宇平时用什么交通工具？"),
    ("小茵在学校里最喜欢画画。", "小茵偏爱哪门课程？"),
    ("梅园的门卡在玄关抽屉。", "进梅园那张通行证放哪了？"),
    ("雪杉订阅项每半年续费一次。", "雪杉会员多长时间要再交钱？"),
    ("红枫的夜班可以远程值守。", "红枫晚上轮岗能在家干吗？"),
    ("云帆发布前先保留上一版镜像。", "云帆上线以前要做什么回退准备？"),
]

BILINGUAL = [
    ("晨会从八点半开始。", "When does the morning meeting start?", []),
    ("我习惯用左手打网球。", "Which hand do I play tennis with?", []),
    ("登山包里有备用雨衣。", "Where is my spare raincoat?", []),
    ("Credit card statements arrive monthly.", "信用卡账单多久寄一次？", []),
    ("The guest room has a red carpet.", "客房地毯是什么颜色？", []),
    ("Take the ferry from the west pier.", "坐轮渡从哪个码头出发？", []),
    ("公益讲座的预约在下周五。", "When can I reserve a charity lecture?", ["charity lecture"]),
    ("工作日的午餐先选素菜。", "Any special weekday lunch preferences?", ["weekday lunch"]),
    ("The mountain hut is closed in winter.", "山间小屋什么时候关闭？", ["山间小屋"]),
    ("The post office is beside the canal.", "邮局附近有河吗？", ["邮局"]),
    ("Falcon 的值班负责人是余浩。", "Who is on call for Falcon?", []),
    ("Helios 的预算控制在三万元以内。", "What is the spending cap for Helios?", []),
    ("The Lotus database is copied to tape.", "Lotus 数据库用什么介质备份？", []),
    ("Raven stores its backups in Ireland.", "Raven 备份在哪个国家？", []),
    ("高铁 G179 的座位是靠窗的。", "Is G179 an aisle seat?", []),
    ("Evan takes flute lessons on Wednesdays.", "Evan 哪天上长笛课？", []),
    ("Nadia 的甜点不要加花生。", "Which topping does Nadia avoid?", []),
    ("Pico release builds use Rust.", "Pico 正式版用的开发语言？", []),
    ("We use Pacific time for Anvil.", "Anvil 按哪个时区算？", []),
    ("Lemon 代理的监听端口是七千。", "What port does the Lemon proxy bind to?", []),
]

PEOPLE = "Carla Elias Robin Jade Mina Tomas Sylvia Hugo Ben Ezra Iris Damon June Camille Ruth Clark Leon Omar Tess Simon".split()
PROJECTS = "studio marina acorn seabird glacier kappa canyon beacon atlas maple quarry delta solar cobalt summer echo coral cedar coast april".split()
COLORS = "red blue amber purple green silver ochre pink gold white violet".split()
REGIONS = "northern inland southern eastern coastal".split()
ROLES = "nurse teacher librarian painter driver".split()
SHIFTS = "Monday Tuesday Wednesday Thursday Friday".split()
HISTORY = "avocado lentil almond plum hazelnut millet pecan lychee lentils barley oat durian walnut rice peach".split()


def digest(value):
    data = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(data.encode()).hexdigest()


def generate():
    rng = random.Random(SEED)
    notes, cases = {}, []

    def note(body, *, title="Notebook", project=None, bot=None, status="active", aliases=(), old=False):
        scope = "global"
        if bot and project:
            scope = {"bot_project": {"bot_id": bot, "project_key": project}}
        elif project:
            scope = {"project": {"project_key": project}}
        elif bot:
            scope = {"bot": {"bot_id": bot}}
        # Opaque stems break any correlation between row order and relevance.
        key = digest([body, scope, title])[:15]
        assert key not in notes
        notes[key] = dict(key=key, body=body, title=title, scope=scope, status=status,
                          created="2004-02-21T12:00:00Z" if old else "2025-09-29T17:30:00Z",
                          aliases=list(aliases))
        return key

    def case(category, query, *keys, project=None, bot=None, context="",
             classification="ANSWERABLE", fact=None):
        ident = f"RETRIEVAL-HARD-{len(cases) + 1:03}"
        if category == "control":
            ident = f"CONTROL-{len(cases) - sum(COUNTS.values()) + 1:03}"
        accessible = [key for key in keys if notes[key]["status"] == "active"
                      and classification != "UNAUTHORIZED"]
        targets = {key: fact or notes[key]["body"] for key in keys}
        cases.append(dict(id=ident, category=category, query=query, targets=targets,
                          accessible_targets=accessible, classification=classification,
                          multiple_valid=len(accessible) > 1, project=project, bot=bot, context=context,
                          expect_empty=classification in ("NO_RELEVANT_FACT", "UNAUTHORIZED"),
                          clarification=classification in ("AMBIGUOUS", "INSUFFICIENT_CONTEXT")))

    for fact, query in PARAPHRASES:
        case("paraphrase", query, note(fact))
    for i, who in enumerate(PEOPLE):
        # One shared surname, distinct relationships. Ask ambiguously in four cases.
        sibling = note(f"{who} Reed's brother travels to {PROJECTS[i]} every winter.")
        parent = note(f"{who} Reed's mother travels to {PROJECTS[-1 - i]} every winter.")
        if i % 5 == 0:
            case("people", f"Where does {who} Reed's relative travel in winter?", parent, sibling,
                 classification="AMBIGUOUS")
        else:
            relationship = "mother" if i % 2 else "brother"
            case("people", f"{who} Reed, where does their {relationship} spend the colder months?",
                 parent if i % 2 else sibling)
    for fact, query, aliases in BILINGUAL:
        case("cross_language", query, note(fact, aliases=aliases))
    for i, project in enumerate(PROJECTS):
        note(f"The current {project} grant deadline is June {i + 1}.", status="expired", old=True)
        note(f"The current {project} grant deadline could be July {i + 2}.", status="draft")
        fact = f"The {project} submission window closes on August {i + 3}."
        case("time", f"When is the current {project} grant deadline?", note(fact))
    # A genuine cartesian collision: each pair of attributes occurs in five
    # subjects, and the stated replacement value belongs to many other rows.
    for r, region in enumerate(REGIONS):
        for j, role in enumerate(ROLES):
            shift = SHIFTS[(r + j) % len(SHIFTS)]
            for k, day in enumerate(SHIFTS):
                color = COLORS[(r + j + k) % len(COLORS)]
                fact = f"The {region} {role} covering {day} picks up a {color} pass at reception."
                key = note(fact, title=f"{region} office")
                if day == shift:
                    replacement = COLORS[(r + j + k + 3) % len(COLORS)]
                    case("template", f"The {region} {role} covering {day} now picks up a "
                         f"{replacement} pass at reception, please update the schedule.", key)
    for i, project in enumerate(PROJECTS):
        bot = "planner" if i % 3 == 2 else None
        answer = note(f"Nightly builds upload to the {COLORS[i % len(COLORS)]} bucket.",
                      title="Deployment plan", project=project, bot=bot)
        case("project", "Where do nightly builds upload?", answer, project=project, bot=bot)
    for n in range(90):
        note(f"Where do nightly builds upload? To the offshore volume {n}.",
             project=f"other-{n}", title="Nightly builds")
    for i, who in enumerate(PEOPLE):
        target = note(f"{who} Keller's commute usually takes {i + 7} minutes.", title="Travel times")
        if i % 5:
            case("dialogue", "And how long does their commute take?", target,
                 context=f"I am updating the page for {who} Keller.")
        else:
            case("dialogue", "How many minutes does that person need for the commute?",
                 classification="INSUFFICIENT_CONTEXT")
    for i, project in enumerate(PROJECTS):
        lines = [f"- Shift {n + 1}: visitors in {project} sign in at the front desk." for n in range(55)]
        answer = f"- The courier for {project} collects return parcels from bay {i + 9}."
        lines.insert(rng.randrange(31, 52), answer)
        target = note("\n".join(lines), title=f"{project} shift register")
        case("long_note", f"Which bay has the courier returns for {project}?", target, fact=answer)
    for i, food in enumerate(HISTORY):
        target = note(f"The original {food} recipe called for {10 + i} grams of sugar.", old=True)
        for j in range(3):
            note(f"The latest {food} menu serves {j + 2} people.", title="Weekly plan")
        case("historical", f"How sweet was the first {food} recipe?", target)
    for i, who in enumerate(PEOPLE[:5]):
        hidden = note(f"{who} confidential account at the {PROJECTS[i]} credit union.", bot="treasurer")
        case("absent", f"{who} confidential account", hidden, bot="guest", classification="UNAUTHORIZED")
        deleted = note(f"{who} reserved the penthouse suite at {PROJECTS[i]} inn.", status="forget")
        case("absent", f"{who} penthouse suite reservation", deleted, classification="NO_RELEVANT_FACT")
    for subject in ("leopard", "orangutan", "alligator", "macaw", "pigeon"):
        case("absent", f"{subject} rescue sanctuary", classification="NO_RELEVANT_FACT")
    assert Counter(c["category"] for c in cases) == COUNTS
    for n in range(30):
        label = f"PO{rng.randrange(10**7, 10**8)}"
        case("control", label, note(f"Purchase order {label} ships in {n + 1} days."))
    rows = list(notes.values())
    rng.shuffle(rows)
    return {"seed": SEED, "notes": rows, "cases": cases}
