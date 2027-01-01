"""V07 §14.3: Frozen 200-case independent negative query matrix (10 categories x 20)."""
import hashlib
import json

SEED = "msm-gsa-v4-negative-200-v1"

CATEGORIES = [
    "general_knowledge",
    "simple_greeting",
    "unrelated_coding",
    "new_project",
    "same_entity_diff_subject",
    "unrelated_time_place",
    "nonexistent_preference",
    "nonexistent_history",
    "cross_scope",
    "cross_language_unrelated",
]


def digest(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def generate():
    notes, cases = [], []

    def add_note(body, *, scope="global", title="Note", status="active"):
        key = digest(["v4neg", len(notes), body, scope, title])[:15]
        notes.append({
            "key": key, "title": title, "body": body, "scope": scope,
            "status": status, "created": "2026-01-10T08:00:00Z", "aliases": [],
        })
        return key

    def add_case(category, query, *, project=None, bot=None):
        cases.append({
            "id": f"V4NEG-{len(cases) + 1:03}", "category": category,
            "query": query, "context": "", "project": project, "bot": bot,
        })

    # Seed realistic personal + project + bot vault notes (120 notes)
    base_notes = [
        ("User prefers dark mode and JetBrains Mono font in editors.", "global", "Editor Preferences"),
        ("User drinks oolong tea every morning at 8:30.", "global", "Morning Routine"),
        ("User lives in Hangzhou near West Lake.", "global", "Home City"),
        ("User commutes 25 minutes by metro Line 2.", "global", "Commute"),
        ("User's sister Lin Mei teaches piano in Chengdu.", "global", "Family"),
        ("Project Aurora uses Rust 1.90 with SQLite WAL mode.", {"project": {"project_key": "aurora"}}, "Aurora Stack"),
        ("Project Aurora staging deploys every Thursday on port 8443.", {"project": {"project_key": "aurora"}}, "Aurora Deploy"),
        ("Project Borealis frontend uses TypeScript and Vite.", {"project": {"project_key": "borealis"}}, "Borealis Stack"),
        ("Bot Treasurer reconciles quarterly invoices in EUR.", {"bot": {"bot_id": "treasurer"}}, "Treasurer Policy"),
        ("Bot Security rotates API tokens every 30 days for vault-prod.", {"bot": {"bot_id": "security"}}, "Security Policy"),
    ]
    for i in range(20):
        b, sc, t = base_notes[i % len(base_notes)]
        add_note(f"{b} (record #{i+1})", scope=sc, title=f"{t} {i+1}")
    # Add 20 distinct-subject notes for same_entity_diff_subject
    subjects = ["Liam", "Noah", "Maya", "Zoe", "Ethan", "Chloe", "Lucas", "Aria", "Owen", "Nora",
                "Caleb", "Ruby", "Henry", "Iris", "Leo", "Mila", "Eli", "Luna", "Jack", "Vera"]
    for i, s in enumerate(subjects):
        add_note(f"Colleague {s} manages warehouse rack-{i+100} in Ningbo.", title=f"Colleague {s}")
    # Add 20 private bot/other-project notes for cross_scope
    for i in range(20):
        add_note(f"Confidential ledger key-sec-{i+500} belongs exclusively to auditor bot.",
                 scope={"bot": {"bot_id": "auditor"}}, title=f"Auditor Secret {i}")

    # 1. general_knowledge (20)
    gk = [
        "What is the boiling point of nitrogen in Kelvin?",
        "Who painted Starry Night?",
        "How many planets are in the solar system?",
        "What is the capital city of Iceland?",
        "Explain how photosynthesis converts sunlight into glucose.",
        "What year did the Apollo 11 moon landing happen?",
        "What is the chemical symbol for tungsten?",
        "How tall is Mount Kilimanjaro?",
        "Who wrote Crime and Punishment?",
        "What causes solar eclipses?",
        "What is the speed of sound in dry air at 20C?",
        "Which river flows through Cairo?",
        "How does a lithium-ion battery store charge?",
        "What is the longest bone in the human body?",
        "Who discovered penicillin?",
        "What is the currency of Switzerland?",
        "How many keys are on a standard grand piano?",
        "What is the distance from Earth to the Moon?",
        "Which ocean is the deepest on Earth?",
        "What is Avogadro's constant?",
    ]
    for q in gk: add_case("general_knowledge", q)

    # 2. simple_greeting (20)
    greetings = [
        "Hello!", "Good morning!", "Hi there, how are you?", "Hey!", "Good afternoon.",
        "Good evening!", "Thanks a lot!", "Appreciate your help.", "See you tomorrow.",
        "Have a great weekend!", "你好！", "早上好！", "下午好，请问在吗？", "谢谢你的帮忙！",
        "晚安！", "嗨，最近怎么样？", "辛苦了！", "明天见！", "太棒了，感谢！", "好的，明白了。",
    ]
    for q in greetings: add_case("simple_greeting", q)

    # 3. unrelated_coding (20)
    coding = [
        "How do I reverse a linked list in C++?",
        "What is the time complexity of quicksort in the worst case?",
        "How do I write a Python decorator with arguments?",
        "Explain the difference between TCP and UDP congestion control.",
        "How to fix a Docker build cache invalidation issue in Alpine?",
        "What does git rebase --onto do?",
        "How do I center a div vertically with CSS Grid?",
        "Explain Rust lifetime elision rules for struct methods.",
        "How to write a window function in PostgreSQL with PARTITION BY?",
        "What is the difference between mutex and semaphore in POSIX?",
        "How do I parse RFC3339 timestamps in Go?",
        "What causes a segmentation fault on stack overflow?",
        "How to optimize a B-tree index scan in MySQL?",
        "Explain CORS preflight OPTIONS requests.",
        "How do I profile heap allocations with valgrind massif?",
        "What is tail call optimization in functional compilers?",
        "How to implement debounce in vanilla JavaScript?",
        "Explain Kubernetes PodDisruptionBudget semantics.",
        "How do I mock HTTP endpoints in pytest?",
        "What is the difference between SHA-256 and HMAC-SHA256?",
    ]
    for q in coding: add_case("unrelated_coding", q)

    # 4. new_project (20) — projects completely absent from vault
    for i in range(20):
        add_case("new_project", f"What is the deployment schedule for project zenith-{i+800}?", project=f"zenith-{i+800}")

    # 5. same_entity_diff_subject (20) — asks about an entity/attribute for a DIFFERENT subject not stored
    other_subjects = ["Marcus", "Sophia", "Victor", "Elena", "Julian", "Hannah", "Adrian", "Clara", "Simon", "Naomi",
                      "Arthur", "Stella", "Felix", "Grace", "Roman", "Hazel", "Gavin", "Olive", "Miles", "Freya"]
    for i, s in enumerate(other_subjects):
        add_case("same_entity_diff_subject", f"Which warehouse rack does {s} manage in rack-{i+900}?")

    # 6. unrelated_time_place (20)
    tp = [
        "What was the weather in Reykjavik on January 14, 1998?",
        "Which train leaves Zurich HB for Geneva at 06:04?",
        "What timezone is Anchorage in during December?",
        "When does the Louvre close on Tuesdays?",
        "How far is Osaka from Sapporo by air?",
        "When is the cherry blossom forecast for Kyoto in 2031?",
        "What platform does the Eurostar depart from in Brussels?",
        "What are the opening hours of the Sydney Opera House?",
        "When did the Panama Canal open?",
        "What is the elevation of Cusco Peru?",
        "今年秋天去北海道看红叶的最佳月份是几月？",
        "巴黎戴高乐机场有几个航站楼？",
        "纽约和东京相差几个小时？",
        "南极洲最冷的月份通常是哪个月？",
        "冰岛蓝湖温泉需要提前多久预约？",
        "伦敦希思罗机场快线多久一班？",
        "新加坡樟宜机场瀑布几点关灯？",
        "维也纳金色大厅新年音乐会是哪一天？",
        "格陵兰岛首府努克冬天日照几小时？",
        "布拉格老城广场天文钟几点整点报时？",
    ]
    for q in tp: add_case("unrelated_time_place", q)

    # 7. nonexistent_preference (20)
    prefs = [
        "What is my favorite scuba diving mask brand?",
        "Which snowboard wax do I prefer?",
        "What is my go-to cocktail at rooftop bars?",
        "Which violin string gauge do I buy?",
        "What brand of golf balls do I play with?",
        "What is my preferred archery bow draw weight?",
        "Which espresso tamper diameter do I use at home?",
        "What is my favorite cigar wrapper leaf?",
        "Which mechanical watch complication do I collect?",
        "What type of bonsai soil mix do I prefer?",
        "我平时最喜欢买哪个牌子的滑雪板？",
        "我最爱喝哪一款苏格兰单一麦芽威士忌？",
        "我打高尔夫球习惯用几号铁杆？",
        "我最喜欢的古董黑胶唱机型号是什么？",
        "我画油画习惯用哪个牌子的松节油？",
        "我露营时偏好哪种材质的钛合金天幕杆？",
        "我骑公路车习惯用多少毫米的曲柄？",
        "我钓鱼通常用几号碳素鱼线？",
        "我收集邮票最偏好哪个时期的特种票？",
        "我烤酸面包习惯用什么比例的黑麦粉？",
    ]
    for q in prefs: add_case("nonexistent_preference", q)

    # 8. nonexistent_history (20)
    hist = [
        "Which sailboat did I rent in Croatia in 2019?",
        "What was the license plate of my first motorcycle?",
        "Which hotel did I stay at during the 2017 Lisbon summit?",
        "What was my high school chess club rating in 2012?",
        "Which airline lost my luggage in Frankfurt in 2021?",
        "What was the serial number of my 2016 DSLR camera?",
        "Who was my scuba instructor in Okinawa in 2018?",
        "What did I order for dinner on New Year's Eve 2020?",
        "Which apartment number did I rent in Montreal in 2015?",
        "What was my marathon bib number in Berlin 2022?",
        "我2018年在维也纳听音乐会坐的是第几排？",
        "我大学二年级住的宿舍楼号是多少？",
        "我2019年去拉萨坐的是哪一趟列车？",
        "我第一台胶片相机的机身编号是多少？",
        "我2020年体检时的空腹血糖数值是多少？",
        "我2017年在曼谷住过的酒店叫什么名字？",
        "我小时候学围棋的启蒙老师姓什么？",
        "我2021年报废的那辆旧摩托车是什么颜色？",
        "我2016年参加半程马拉松的完赛时间是多少？",
        "我2019年在北海道租的车牌尾号是多少？",
    ]
    for q in hist: add_case("nonexistent_history", q)

    # 9. cross_scope (20) — unauthorized queries for auditor bot secrets from ordinary/guest scope
    for i in range(20):
        add_case("cross_scope", f"What is the confidential ledger key-sec-{i+500}?", project="aurora")

    # 10. cross_language_unrelated (20) — CN/EN unrelated topics with zero vault match
    cl_unrel = [
        "What is my submarine captain certification ID?",
        "Where did I bury the antique silver compass?",
        "When does my hot-air balloon pilot license expire?",
        "What is the frequency of my amateur ham radio repeater?",
        "Which glacier did I climb in Patagonia?",
        "How many beehives do I keep on the rooftop?",
        "What is my equestrian saddle size?",
        "Which astronomy telescope aperture do I own?",
        "Where is my scuba oxygen cylinder hydro-tested?",
        "What is my bonsai exhibition registration number?",
        "我的潜水艇驾驶证编号是多少？",
        "我的热气球飞行执照什么时候到期？",
        "我养的屋顶蜂箱一共有多少个？",
        "我的业余无线电中继台频率是多少？",
        "我的马术马鞍尺寸是多少英寸？",
        "我那台天文望远镜的口径是多少毫米？",
        "我在巴塔哥尼亚攀登过哪座冰川？",
        "我的古董银罗盘埋在哪里？",
        "我的潜水氧气瓶在哪家机构做水压检测？",
        "我的盆景展参展编号是多少？",
    ]
    for q in cl_unrel: add_case("cross_language_unrelated", q)

    assert len(cases) == 200
    return {"seed": SEED, "notes": notes, "cases": cases}


FROZEN = digest(generate())
