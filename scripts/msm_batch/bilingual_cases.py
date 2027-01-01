"""Frozen 60-case bilingual retrieval matrix (30 zh->en, 30 en->zh).

No translations or synonyms are added to the product vocabulary. Each note is
one durable fact in the source language; the query is natural language in the
other language. Some facts keep a shared entity identifier (proper name,
version, number) so lexical/entity retrieval can bridge the language gap;
others have deliberately low lexical overlap. Labels never enter the prompt.
"""
import hashlib
import json

SEED = 330601


def digest(value):
    data = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(data.encode()).hexdigest()


PAIRS = [
    # (source language, fact, query)
    ("zh", "会议室在十二楼东侧。", "Where is the conference room?"),
    ("zh", "我通常在周三去游泳。", "Which weekday do I usually swim?"),
    ("zh", "备用钥匙放在厨房抽屉。", "Where do I keep the spare key?"),
    ("zh", "报销单需要在月底前提交。", "When are expense claims due?"),
    ("zh", "我的自行车是蓝色的。", "What colour is my bicycle?"),
    ("zh", "咖啡机每周五清洗。", "When is the coffee machine cleaned?"),
    ("zh", "新版本 v4.2 支持离线模式。", "Does version v4.2 support offline mode?"),
    ("zh", "客户的对接人是林晓。", "Who is the client contact?"),
    ("zh", "测试服务器在东京机房。", "Where is the test server hosted?"),
    ("zh", "我更喜欢深色界面。", "Which interface theme do I prefer?"),
    ("zh", "周末我带孩子去图书馆。", "Where do I take my child on weekends?"),
    ("zh", "项目代号是北极星。", "What is the project codename?"),
    ("zh", "午饭我一般吃素面。", "What do I usually eat for lunch?"),
    ("zh", "护照放在书房保险箱。", "Where is my passport kept?"),
    ("zh", "电梯维修持续到下周二。", "How long does the elevator maintenance last?"),
    ("zh", "我使用 Vim 编辑 Markdown。", "Which editor do I use for Markdown?"),
    ("zh", "发票抬头写星辰科技。", "What company name goes on invoices?"),
    ("zh", "晨跑路线沿着河堤。", "Where is my morning run route?"),
    ("zh", "密码提示是我最爱的山。", "What is my password hint?"),
    ("zh", "年度预算上限是八十万元。", "What is the annual budget cap?"),
    ("zh", "我妈妈住在南方的海边。", "Where does my mother live?"),
    ("zh", "演示文稿使用十六比九比例。", "What aspect ratio do my slides use?"),
    ("zh", "备用药放在客厅柜子第二层。", "Where is the emergency medicine?"),
    ("zh", "团队周会在周四上午十点。", "When is the team weekly meeting?"),
    ("zh", "我的工位靠窗。", "Where is my desk located?"),
    ("zh", "PDF 导出有水印设置。", "Does PDF export include a watermark?"),
    ("zh", "邻居养了一只橘猫。", "What pet does my neighbour have?"),
    ("zh", "充电线收纳在背包侧袋。", "Where is the charging cable?"),
    ("zh", "我每年九月体检。", "When is my annual check-up?"),
    ("zh", "数据库备份保留三十天。", "How long are database backups kept?"),
    ("en", "The parking permit is in the glove box.", "停车证放在哪里？"),
    ("en", "I take the train to work on rainy days.", "下雨天我怎么上班？"),
    ("en", "The dentist appointment is on Friday morning.", "牙医预约在什么时候？"),
    ("en", "My laptop wallpaper is a lighthouse photo.", "我的电脑壁纸是什么照片？"),
    ("en", "The spare charger stays in the top drawer.", "备用充电器收在哪？"),
    ("en", "Release notes are drafted in Notion.", "发布说明在哪里起草？"),
    ("en", "The kitchen tap was repaired last Monday.", "厨房水龙头什么时候修好的？"),
    ("en", "My gym locker number is 318.", "我的健身房储物柜号码是多少？"),
    ("en", "The team uses Figma for mockups.", "团队用什么做原型图？"),
    ("en", "I drink green tea every afternoon.", "我下午通常喝什么？"),
    ("en", "The invoice reference starts with INV-77.", "发票编号以什么开头？"),
    ("en", "The warehouse closes at six on Saturdays.", "仓库周六几点关门？"),
    ("en", "My sister works as a pharmacist.", "我姐姐做什么工作？"),
    ("en", "The project deadline moved to November 3.", "项目截止日期改到了什么时候？"),
    ("en", "The router reset button is at the back.", "路由器重置键在哪里？"),
    ("en", "I keep receipts in a black folder.", "收据放在哪个文件夹？"),
    ("en", "The onboarding session covers security basics.", "入职培训涵盖什么内容？"),
    ("en", "The bike lock combination is 4821.", "自行车锁密码是多少？"),
    ("en", "I usually work from the second floor.", "我通常在几楼工作？"),
    ("en", "The subscription renews every April.", "订阅每年几月续费？"),
    ("en", "The fire drill is scheduled for Wednesday.", "消防演练安排在周几？"),
    ("en", "My morning alarm rings at 6:45.", "我的早晨闹钟几点响？"),
    ("en", "The courier pickup point is near the bakery.", "快递取件点附近有什么？"),
    ("en", "The new API endpoint is /v2/orders.", "新的 API 端点是什么？"),
    ("en", "I bought a standing desk in January.", "我什么时候买的升降桌？"),
    ("en", "The guest wifi password is printed on the fridge.", "访客 wifi 密码印在哪里？"),
    ("en", "The museum is closed on Tuesdays.", "博物馆周几闭馆？"),
    ("en", "My phone plan includes 20 GB of data.", "我的话费套餐含多少流量？"),
    ("en", "The holiday rota is posted on the intranet.", "假期排班表发在哪里？"),
    ("en", "The printer uses A4 paper only.", "打印机使用什么尺寸的纸？"),
]


def generate():
    assert len(PAIRS) == 60
    notes, cases = [], []
    for index, (language, fact, query) in enumerate(PAIRS):
        key = digest(["bilingual", index, language, fact])[:15]
        notes.append({
            "key": key,
            "title": "Notebook",
            "body": fact,
            "scope": "global",
            "status": "active",
            "created": "2025-11-02T09:00:00Z",
            "aliases": [],
        })
        cases.append({
            "id": f"BILINGUAL-{index + 1:03}",
            "query": query,
            "context": "",
            "project": None,
            "bot": None,
            "category": "cross_language",
            "language": "zh_to_en" if language == "zh" else "en_to_zh",
            "target": key,
            "expected": fact,
        })
    return {"seed": SEED, "notes": notes, "cases": cases}


FROZEN = digest(generate())
