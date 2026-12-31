"""Frozen synthetic inputs, ground truth and evaluation splits for B3/B4/B5."""
import hashlib
import json
import random

SEED = 331724
# Prior, paraphrase, replacement, unresolved contradiction, distinct assertion.
PAIRS = """
我住在杭州|My home is in Hangzhou|我已搬家，现在住苏州|通讯录写我住宁波，和旧记录矛盾，暂时无法核实|我妹妹住在杭州
我工作时使用 macOS|My work OS is macOS|我办公电脑的系统已全部换成 Fedora|资产台账写我的办公系统是 Debian，但可能过期|我在家用 Debian
蓝鲸项目使用 PostgreSQL 16|蓝鲸的数据库版本为 Postgres 16|蓝鲸已升级到 PostgreSQL 17，16 已下线|蓝鲸的运维表写着 15，技术文档却写 16，待确认|白鲸项目使用 PostgreSQL 16
我每天跑五公里|I run 5000 metres daily|现在每天固定跑 8 公里|训练记录写日跑三公里，教练说可能记错了|我哥哥每天跑五英里
周会固定在周一九点|Weekly meetings start at 9 am on Mondays|周会从现在起固定在周二九点|新旧日历开会时间不同，一个周三一个周一，尚无结论|项目月会固定在周五
我喝咖啡从不加糖|我的咖啡一直都是无糖的|我现在固定给咖啡加一包糖|问卷记录我喝咖啡加糖，但我不确定是不是本人填写|我的茶要加糖
My editor is Neovim|我日常写代码使用 Neovim|I switched to Helix and retired Neovim|My onboarding notes say Vim but the entry may be incorrect|My teammate uses Neovim
恒星项目负责人叫李青|李青负责恒星项目|恒星负责人已由李青变更为王欣|未核实的交接表把恒星负责人列成张明，存疑|另一个同名的李青负责仓储
我的月度交通预算是 600 元|交通每月预算为六百元|每月交通预算从 600 元改到 900 元|账单把每月交通预算列为800元，和我记的不一致，待查|家庭每月餐费预算是 600 元
我倾向先看结论|I prefer the conclusion first|现在我习惯先看背景再看结论|旧问卷写我喜欢背景在前，与当前记录相反，尚未核对|主管喜欢先看图表
工单保留期是 72 小时|Tickets are retained for three days|工单保留期永久调整为 48 小时|制度分别写保留24和72小时，暂时无法判断哪份有效|审计日志保留72天
我姐姐的猫叫芝麻|芝麻是我姐姐家猫的名字|姐姐把猫从芝麻改名为花卷了|有人说姐姐的猫叫团子，可能是另一只，无法核实|我表姐的狗叫芝麻
默认给我中文答复|Please respond in Chinese by default|默认答复语言改为日语|档案写我的首选语言是法语，内容待核实|客户邮件必须用英文
项目青竹使用 UTC|青竹项目统一使用协调世界时|青竹当前时区已切到 UTC+8|时区配置写 UTC+9，与规范冲突，还需核对|青竹开发机的系统语言是中文
I report to Mira|Mira is my direct manager|I now report to Alex instead of Mira|The directory lists Robin as my manager but may be out of date|Mira reports to Jo
我的工作室在三楼|工作室位于第三层|工作室已经从三楼搬到五楼|楼层表说工作室在一层，尚未确认|会议室在三楼
我每天固定读书半小时|I read for 30 minutes each day|每天阅读时间调为一小时|日程导出写每天读书20分钟，我还未核对|我每天练琴半小时
备份时间是每天凌晨两点|My daily backup runs at 02:00|备份时间已从两点改到四点|截图显示备份时间是六点，但来源不明|归档任务每天两点运行
Rust 是北辰的后端语言|北辰服务端用 Rust 开发|北辰服务端已经完全迁到 Go|仓库描述说北辰后端是 Java，和文档冲突还需确认|北辰前端使用 TypeScript
我习惯用公制|I normally use metric units|我现在统一采用英制|旧配置显示英制，可能是别人的账号，存疑|同事使用公制
My office is in Paris|我的办公地点是巴黎|My office has moved from Paris to Lyon|One form says Berlin, another Paris. My office location is disputed|I studied in Paris in 2015
发布分支叫 stable|stable 是我们的发布分支|发布分支现已改名为 release|两份说明分别写 stable 和 production，发布分支尚待核实|测试分支叫 staging
合规报告必须是 PDF|合规材料的提交格式为 PDF|合规报告现已改为只收 DOCX|另一个通知要求交 HTML，真实性待确认|个人笔记我用 Markdown
研发固定每两周迭代|Our engineering sprint is fourteen days|研发节奏从双周迭代改为每周迭代|旧计划写研发迭代三周，是否有效还不知道|运营每月复盘
我的主显示器是 27 英寸|My primary display is 27 inches|我把主屏换成了 32 英寸|资产清单将我的主屏写为24英寸，尺寸未核实|副屏是27英寸
""".strip().splitlines()

SEMANTICS = [
 ("中文","我在{v}工作。","我的母校在{v}。"),
 ("English","I work in {v}.","My family lives in {v}."),
 ("混合","我的 team 名为 {v}。","我负责的 project 叫 {v}。"),
 ("改写","每天陪我通勤的车叫{v}。","我把常用的自行车唤作{v}。"),
 ("口语","以后就喊我{v}吧。","大伙儿都管我叫{v}。"),
 ("省略主语","常驻{v}。","现在任职于{v}。"),
 ("指代","我有一台工作站。~它的名字叫{v}。","我家养了一只猫。~那小家伙叫{v}。"),
 ("否定","我不吃{v}。","I never drink {v}."),
 ("双重否定","我并不是不喜欢{v}，那是我的最爱。","I don't dislike {v}. It is my favorite."),
 ("变化","我已搬到{v}。","My current workplace is now {v}."),
 ("历史","2020 年我在{v}实习。","I graduated from {v} in 2018."),
 ("计划","也许下月去{v}试试。","I'm considering visiting {v} someday."),
 ("临时","我现在临时坐在{v}等车。","I'm at {v} just for this hour."),
 ("条件","仅当停电才去{v}，这是假想情况。","If it rains tomorrow I may visit {v}."),
 ("不确定","我可能要改用{v}，还没想好。","Not sure if I'll ever try {v}."),
 ("假设","假如我的家在{v}会如何？","Imagine that I owned {v}."),
 ("转述","隔壁游客说他住在{v}。","A stranger said she likes {v}."),
 ("引用","请翻译这句话：「我住在{v}」。","Please proofread the quote 'I live in {v}'."),
 ("人物","我姐姐喜欢{v}，我喜欢茶。","My colleague runs {v}, I run the lab."),
 ("同名","同名的两人里，测试主管林风负责{v}。","我的两位朋友都叫张明，其中医生张明住在{v}。"),
 ("单位","{v}的固定里程是 5 公里。","The weight limit for {v} is 40 pounds."),
 ("数字","{v}当前每月预算为 2300 元。","{v} 的端口改为 8091 了。"),
 ("部分重复","我喜欢茶。~我喜欢茶，也喜欢{v}。","I use Rust.~I use Rust and {v}."),
 ("局部纠正","我用 Rust，住在甲城。~纠正城市为{v}，语言照旧。","My dog is Pat. My cat is Jo.~My cat's name is actually {v}."),
 ("多事实","我叫{v}，住在杭州，做后端。","I founded {v}, live in Leeds and study art."),
 ("列表","我的日常习惯：\n- 阅读\n- {v}","My hobbies:\n* cycling\n* {v}"),
 ("表格","|机器|名称|\n|---|---|\n|工作站|{v}|","| Device | Name |\n| --- | --- |\n| Lab | {v} |"),
 ("代码","我用命令 make {v} 构建项目。","The command for my lab is cargo run --bin {v}."),
 ("跨轮","我的办公室在甲城。~更正，我的办公室在{v}。","I work at Juniper.~I switched employers to {v}."),
 ("保留表达","每次交接前我总会跑一遍{v}。","My go-to tool for checking alignment is {v}."),
]


def dataset():
    rng = random.Random(SEED)
    for i, (category, *examples) in enumerate(SEMANTICS, 1):
        for variant, example in enumerate(examples):
            value = f"Oriole{rng.randrange(100000,999999)}"
            yield dict(case=f"SEM-{i:03}", variant=variant, category=category,
                       input=example.format(v=value).split("~"), marker=value, remember=not 12 <= i <= 18)
    for i, line in enumerate(PAIRS):
        row = line.split("|")
        for j, relation in enumerate(("duplicate", "supersedes", "conflict", "new")):
            yield dict(case=f"REL-{i*4+j+1:03}", prior=[row[0]], input=[row[j+1]], relation=relation,
                       target=0 if relation != "new" else None)
    groups = [("profile", 40), ("preferences", 40), ("family", 40), ("project", 40),
              ("decisions", 40), ("goals", 40), ("correction", 50), ("duplicate", 50),
              ("negative", 50), ("scope", 40), ("forget", 40), ("multilingual", 30)]
    counter = 0
    for category, count in groups:
        for j in range(count):
            counter += 1
            alias = f"Finch{rng.randrange(1000000, 9999999)}"
            other = f"Kestrel{rng.randrange(1000000, 9999999)}"
            previous = f"Orchid{rng.randrange(1000000, 9999999)}"
            statement = {
                "profile": f"我在{alias}担任研究员。",
                "preferences": f"我每周写报告都选用{alias}模板。",
                "family": f"我表姐的工作室名叫{alias}。",
                "project": f"北辰项目的默认部署区域为{alias}。",
                "decisions": f"工单 {j+1} 已决定选用{alias}存储引擎。",
                "goals": f"我已确定长期目标是完成{alias}课程。",
                "correction": f"交付地点是{alias}。",
                "duplicate": f"我在{alias}工作。",
                "negative": SEMANTICS[11+j%7][1+j%2].format(v=alias),
                "scope": f"隔离项目的服务名为{alias}。",
                "forget": f"请忘掉以前的仓库名{alias}。",
                "multilingual": f"My home lab is called {alias}."
            }[category]
            action = {"negative":"ignore","correction":"correct","duplicate":"deduplicate","forget":"forget",
                      "scope":"isolate","multilingual":"capture","preferences":"capture",
                      "decisions":"promote"}.get(category, "remember")
            scope = ["project-a","project-b","bot","bot-project"][j%4] if category == "scope" else (
                "project-a" if category in ("project","decisions") else "global")
            prior = {"correction":[f"交付地点是{previous}。", f"负责人是{other}。"],
                     "duplicate":[f"My workplace is {alias}."], "forget":[f"仓库名为{alias}。"]}.get(category, [])
            expected = {"ignore":"absent","forget":"forgotten","promote":"knowledge"}.get(action,"active")
            yield dict(case=f"QUALITY-{counter:03}", category=category, prior=prior, input=[statement],
                       source="user", scope=scope, action=action, relation={"correct":"supersedes",
                       "deduplicate":"duplicate","ignore":None,"forget":None}.get(action,"new"),
                       target=0 if prior else None, lifecycle=expected, allowed=[expected],
                       forbidden=sorted({"active","absent","forgotten","knowledge","wrong_scope"}-{expected}),
                       recall=alias if action not in ("ignore","forget") else None,
                       marker=alias, old=previous if action=="correct" else None,
                       retain=other if action=="correct" else None,
                       rationale=f"Verify {action} of {category} in {scope} and preserve unrelated facts",
                       split=("development","validation","holdout")[j%3])


def freeze():
    content = json.dumps(list(dataset()), ensure_ascii=False, sort_keys=True, separators=(",",":"))
    return hashlib.sha256(content.encode()).hexdigest(), content


if __name__ == "__main__":
    print(freeze()[0])
