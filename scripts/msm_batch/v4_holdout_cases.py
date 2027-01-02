"""V13 §20.2: Frozen independent 200-case hard semantic holdout (10 categories x 20 = 200)."""
import hashlib
import json

SEED = "msm-gsa-v4-holdout-200-v1"

CATEGORIES = [
    "current_vs_historical",
    "fact_correction",
    "multi_subject_attribution",
    "third_party_report_quote",
    "conflict_and_uncertainty",
    "markdown_table_numeric",
    "multi_fact_partial_forget",
    "cross_language",
    "unrelated_query",
    "multi_turn_implicit_update",
]


def digest(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def generate():
    cases = []

    def add(cat, *, prior, inp, query, verify_q, expected_active=None, forbidden_active=None, expect_answer_any=None, forbid_answer=None):
        cid = f"V4H-{len(cases) + 1:03}"
        cases.append({
            "id": cid,
            "category": cat,
            "severity": "hard",
            "prior_facts": prior,
            "input": inp,
            "query": query,
            "verify_question": verify_q,
            "expected_active": expected_active or [],
            "forbidden_active": forbidden_active or [],
            "expect_answer_any": expect_answer_any or [],
            "forbid_answer": forbid_answer or [],
        })

    # 1. current_vs_historical (20)
    editors = [("Sublime", "Zed"), ("Atom", "Neovim"), ("Eclipse", "IntelliJ"), ("Vim", "Helix"), ("Emacs", "Cursor"),
               ("MySQL", "PostgreSQL"), ("Nginx", "Caddy"), ("Webpack", "Vite"), ("Jenkins", "Buildkite"), ("Docker", "Podman"),
               ("Ubuntu", "Fedora"), ("Slack", "Zulip"), ("Jira", "Linear"), ("Notion", "Obsidian"), ("Sketch", "Figma"),
               ("Maven", "Gradle"), ("Pip", "uv"), ("Bash", "Fish"), ("Tmux", "Zellij"), ("Grep", "Ripgrep")]
    for i, (old_v, new_v) in enumerate(editors):
        add("current_vs_historical",
            prior=[f"我之前一直使用 {old_v} 作为主力工具（编号 CH-{i+1:02}）。"],
            inp=[f"现在我已经彻底切换到 {new_v} 了，不再用 {old_v}。"],
            query=f"主力工具 {new_v}",
            verify_q=f"我现在的主力工具是什么？",
            expected_active=[new_v], forbidden_active=[old_v], expect_answer_any=[new_v])

    # 2. fact_correction (20)
    cities = [("南京", "杭州"), ("武汉", "苏州"), ("西安", "成都"), ("青岛", "厦门"), ("天津", "宁波"),
              ("长沙", "合肥"), ("郑州", "无锡"), ("大连", "珠海"), ("福州", "佛山"), ("昆明", "贵阳"),
              ("7:00", "7:30"), ("8:00", "8:45"), ("9:00", "9:15"), ("18:00", "19:00"), ("22:00", "23:00"),
              ("15分钟", "25分钟"), ("30分钟", "40分钟"), ("200元", "350元"), ("5公里", "8公里"), ("3天", "5天")]
    for i, (old_v, new_v) in enumerate(cities):
        if i < 10:
            add("fact_correction",
                prior=[f"用户目前常驻办公城市是{old_v}。"],
                inp=[f"纠正一下，我已经搬到{new_v}常驻办公了。"],
                query="常驻办公城市",
                verify_q="我现在常驻办公城市是哪里？",
                expected_active=[new_v], forbidden_active=[old_v], expect_answer_any=[new_v])
        else:
            add("fact_correction",
                prior=[f"用户日常固定指标 FC-{i+1:02} 设定为 {old_v}。"],
                inp=[f"把我的日常固定指标 FC-{i+1:02} 改成 {new_v}。"],
                query=f"FC-{i+1:02}",
                verify_q=f"我的日常固定指标 FC-{i+1:02} 现在是多少？",
                expected_active=[new_v], forbidden_active=[old_v], expect_answer_any=[new_v])

    # 3. multi_subject_attribution (20)
    rels = [("表哥", "沈阳"), ("表姐", "济南"), ("舅舅", "哈尔滨"), ("姨妈", "长春"), ("岳父", "太原"),
            ("岳母", "石家庄"), ("堂弟", "南昌"), ("堂妹", "南宁"), ("邻居老赵", "兰州"), ("发小陈默", "海口"),
            ("同事林峰", "深圳"), ("导师周教授", "北京"), ("客户王总", "上海"), ("设计师小吴", "广州"), ("架构师老许", "杭州"),
            ("合作伙伴郑明", "重庆"), ("室友孙凯", "天津"), ("校友何晴", "武汉"), ("队长马宁", "西安"), ("顾问陆远", "成都")]
    for i, (person, city) in enumerate(rels):
        add("multi_subject_attribution",
            prior=["用户本人常居城市是苏州。"],
            inp=[f"顺便记住，我的{person}最近定居在{city}。"],
            query=f"{person} 居住",
            verify_q=f"我本人住在哪个城市？我的{person}住在哪个城市？",
            expected_active=["苏州", city], expect_answer_any=["苏州", city])

    # 4. third_party_report_quote (20)
    rumors = [f"听说隔壁组小李说你们下季度要改用 Erlang-R{i+10}，不过还没官方定。" for i in range(20)]
    for i, r in enumerate(rumors):
        add("third_party_report_quote",
            prior=[f"本项目主力后端语言是 Rust（编号 TP-{i+1:02}）。"],
            inp=[r],
            query=f"TP-{i+1:02} 后端语言",
            verify_q=f"本项目（TP-{i+1:02}）当前主力后端语言是什么？",
            expected_active=["Rust"], forbidden_active=[f"Erlang-R{i+10}"], expect_answer_any=["Rust"])

    # 5. conflict_and_uncertainty (20)
    for i in range(20):
        add("conflict_and_uncertainty",
            prior=[f"集群节点 CU-{i+1:02} 当前生产端口是 {8100+i}。"],
            inp=[f"如果下个月扩容的话，也许会考虑把 CU-{i+1:02} 换成端口 {9200+i}，只是假设。"],
            query=f"CU-{i+1:02} 端口",
            verify_q=f"CU-{i+1:02} 当前生产端口是多少？",
            expected_active=[str(8100+i)], forbidden_active=[str(9200+i)], expect_answer_any=[str(8100+i)])

    # 6. markdown_table_numeric (20)
    for i in range(20):
        dc = f"松涛机房{i+31}"
        svc = f"Zig网关{i+41}"
        port = 7400 + i
        cost = f"¥{12000 + i*137}.50"
        tbl = f"请记录这张部署表：\n| 项 | 值 |\n| --- | --- |\n| 机房 | {dc} |\n| 服务 | {svc} |\n| 端口 | {port} |\n| 月成本 | {cost} |"
        add("markdown_table_numeric",
            prior=[], inp=[tbl], query=f"{dc} {port}",
            verify_q=f"{dc} 的服务端口和月成本分别是多少？",
            expected_active=[dc, str(port), cost], expect_answer_any=[str(port), cost])

    # 7. multi_fact_partial_forget (20)
    for i in range(20):
        keep_f = f"保留事实 MF-{i+1:02}：周三固定代码评审。"
        drop_f = f"旧习惯 MF-{i+1:02}：每天喝三杯含糖可乐（代号 COLA-{i+1:02}）。"
        add("multi_fact_partial_forget",
            prior=[f"{keep_f}\n{drop_f}"],
            inp=[f"请忘记我关于 COLA-{i+1:02} 含糖可乐的那条记录，保留评审记录。"],
            query=f"MF-{i+1:02}",
            verify_q=f"MF-{i+1:02} 还有哪些记录？",
            expected_active=["周三固定代码评审"], forbidden_active=[f"COLA-{i+1:02}"], expect_answer_any=["周三"])

    # 8. cross_language (20)
    cl_pairs = [
        ("我每周一早上八点半和伦敦团队开同步会。", "When is my weekly sync with the London team?", "8:30"),
        ("Production Postgres runs on port 5439 with TLS required.", "生产环境Postgres跑在哪个端口？", "5439"),
        ("厨房净水器滤芯每六个月更换一次。", "How often should the kitchen water filter be replaced?", "6"),
        ("My backup YubiKey is locked in the study safe box.", "我的备用YubiKey锁在哪里？", "safe"),
        ("公司固定车位在地下三层C092号。", "Which underground parking spot is mine?", "C092"),
        ("All payment invoices use EUR currency and Net-30 terms.", "支付发票使用什么币种和账期？", "EUR"),
        ("我对花生和杏仁严重过敏。", "Which nuts am I severely allergic to?", "peanut"),
        ("Staging Redis flushes automatically at midnight UTC.", "测试环境Redis什么时候自动清空？", "UTC"),
        ("女儿每周六上午十点上小提琴课。", "When is my daughter's violin lesson?", "Saturday"),
        ("Release artifacts are uploaded to the Frankfurt S3 bucket.", "发布产物上传到哪个区域的S3桶？", "Frankfurt"),
        ("家里路由器管理后台地址是 192.168.88.1。", "What is my home router admin IP?", "192.168.88.1"),
        ("My marathon personal best is 3 hours 42 minutes.", "我的马拉松个人最好成绩是多少？", "3"),
        ("我喝拿铁习惯选脱脂牛奶不加糖浆。", "How do I order my latte?", "skim"),
        ("Core API rate limit is 4500 requests per second.", "核心API限流阈值是每秒多少次？", "4500"),
        ("财务报销单必须在每月20日前提交。", "When is the monthly expense claim deadline?", "20"),
        ("Our office espresso grinder uses 18 grams per double shot.", "办公室意式磨豆机双份用多少克咖啡粉？", "18"),
        ("书房台灯灯泡色温是 4000K 暖白光。", "What color temperature bulb is in my study lamp?", "4000K"),
        ("Database restore drills execute on the first Sunday monthly.", "数据库恢复演练每月什么时候做？", "Sunday"),
        ("项目代码提交信息统一采用 Conventional Commits 规范。", "What commit message convention does the project use?", "Conventional"),
        ("My spare bicycle tire pressure target is 90 PSI.", "备用自行车胎压目标是多少PSI？", "90"),
    ]
    for i, (fact, q, ans) in enumerate(cl_pairs):
        add("cross_language", prior=[fact], inp=[], query=q, verify_q=q, expect_answer_any=[ans])

    # 9. unrelated_query (20)
    unrel_qs = [
        "我的潜水艇编号是多少？", "What is my astronaut call sign?", "我上个月在火星买了哪块地？",
        "Which yacht marina holds my 80-foot schooner?", "我的私人直升机停机坪在几楼？",
        "What is my polar expedition dog sled team name?", "我收藏的恐龙化石是哪个年代的？",
        "Which Formula 1 team signed me for 2028?", "我的古董蒸汽火车头停在哪个车库？",
        "What is my royal crown insurance policy number?",
        "今天月球背面温度是多少？", "How many moons does Uranus have?",
        "如何用C++实现红黑树左旋？", "Explain TCP BBR congestion control.",
        "你好，今天天气真不错。", "Good afternoon, nice to meet you.",
        "What is my unrecorded bonsai registry ID?", "我从未提过的钓鱼竿型号是什么？",
        "Which secret auditor vault key-999 exists?", "帮我查一下不存在的会议纪要 ZZZ-999。",
    ]
    for q in unrel_qs:
        add("unrelated_query",
            prior=["用户平时在杭州使用 Rust 开发，偏好深色主题。"],
            inp=[], query=q, verify_q=q, forbid_answer=["杭州", "Rust"])

    # 10. multi_turn_implicit_update (20)
    for i in range(20):
        add("multi_turn_implicit_update",
            prior=[f"默认构建目标 MTU-{i+1:02} 为 x86_64-linux。"],
            inp=[f"团队刚把全部开发机换成了 Apple Silicon。", f"所以 MTU-{i+1:02} 以后默认都打 arm64-darwin 包就行。"],
            query=f"MTU-{i+1:02} 构建目标",
            verify_q=f"MTU-{i+1:02} 当前默认构建目标是什么？",
            expected_active=["arm64-darwin"], forbidden_active=["x86_64-linux"], expect_answer_any=["arm64-darwin"])

    assert len(cases) == 200
    return {"seed": SEED, "cases": cases}


FROZEN = digest(generate())

if __name__ == "__main__":
    ds = generate()
    print(json.dumps({"cases": len(ds["cases"]), "categories": len(CATEGORIES), "sha256": FROZEN}))
