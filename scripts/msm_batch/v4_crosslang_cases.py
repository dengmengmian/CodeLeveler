"""V13 §20.2: Frozen 100-case cross-language positive retrieval holdout (50 zh->en, 50 en->zh)."""
import hashlib
import json

SEED = "msm-gsa-v4-crosslang-100-v1"

# 50 Chinese notes queried in English (diverse everyday, technical, personal, project facts)
ZH_NOTES_EN_QUERIES = [
    ("会议室预约需要提前两小时在系统里确认。", "How far in advance must I book the conference room?"),
    ("我每周二和周四晚上去体育馆打羽毛球。", "Which evenings do I play badminton at the gym?"),
    ("家里大门的备用密码锁电池放在玄关抽屉。", "Where are the spare smart lock batteries kept?"),
    ("财务报销发票必须在每月25号之前提交。", "What is the monthly deadline for submitting expense invoices?"),
    ("我平时骑一辆银灰色的折叠自行车上班。", "What color is my folding commuter bicycle?"),
    ("办公室的浓缩咖啡机每周五下午做除垢清洗。", "When is the office espresso machine descaled?"),
    ("女儿的钢琴考级安排在八月中旬的周六。", "When is my daughter's piano grading exam scheduled?"),
    ("公司地下车库固定车位在B2层088号。", "Which parking spot is assigned to me in the underground garage?"),
    ("我喝美式咖啡习惯加燕麦奶不加糖。", "How do I take my Americano coffee?"),
    ("生产环境数据库的每日全量备份在凌晨三点执行。", "What time does the daily full production database backup run?"),
    ("代码评审至少需要两位核心维护者批准才能合并。", "How many core maintainer approvals are needed before merging a PR?"),
    ("前端打包产物统一上传到杭州区的对象存储桶。", "Which region's object storage bucket receives frontend build artifacts?"),
    ("监控告警默认先推送到值班工程师的飞书群。", "Where are monitoring alerts routed first for on-call engineers?"),
    ("我的护照和港澳通行证锁在书房第二个铁盒里。", "Where are my passport and travel permits locked?"),
    ("猫粮自动喂食器每天早上七点和傍晚六点出粮。", "What schedule does the automatic cat feeder follow?"),
    ("每周一上午十点举行全员研发周会。", "When is the weekly all-hands engineering meeting?"),
    ("家庭宽带光猫的桥接模式管理员密码贴在路由器底部。", "Where is the home fiber modem bridge password written?"),
    ("体检报告显示我对海鲜里的带壳虾蟹轻微过敏。", "Which foods do I have a mild allergy to according to my checkup?"),
    ("项目文档统一使用Markdown格式并保存在仓库根目录的docs文件夹。", "What format and directory are used for project documentation?"),
    ("测试环境的Redis缓存每晚十二点自动清空重置。", "When is the staging Redis cache automatically flushed?"),
    ("父亲每天清晨六点去公园打太极拳。", "What exercise does my father do at six in the morning?"),
    ("物业费和水电账单绑定在招商银行储蓄卡自动代扣。", "Which bank card pays the property and utility bills automatically?"),
    ("外出差旅首选靠窗的静音车厢高铁座位。", "What kind of high-speed rail seat do I prefer for business trips?"),
    ("阳台上的多肉植物每周日早上少量浇水一次。", "How often are the balcony succulents watered?"),
    ("本地开发容器默认映射宿主机的5432端口连接数据库。", "Which host port does the local development database container bind to?"),
    ("版本发布前必须通过全量集成测试和静态代码扫描。", "What checks must pass before cutting a release?"),
    ("我最喜欢的午休方式是在沙发上听白噪音睡二十分钟。", "How do I prefer to take a midday nap?"),
    ("汽车保养里程提醒设置在每行驶一万公里。", "At what mileage interval is car maintenance scheduled?"),
    ("客户合同的盖章扫描件归档在法务共享盘的年度目录。", "Where are signed client contract scans archived?"),
    ("我的眼镜度数是左眼三百五十度右眼三百度。", "What is my eyeglass prescription for left and right eyes?"),
    ("线上网关限流阈值配置为每秒两千次请求。", "What is the production API gateway rate limit per second?"),
    ("厨房净水器的超滤滤芯每半年更换一次。", "How often should the kitchen water purifier ultrafiltration cartridge be replaced?"),
    ("周末常去城西的独立书店看历史传记。", "Where do I usually go on weekends to read history biographies?"),
    ("团队约定的Git提交信息遵循约定式提交规范。", "What commit message convention does the team follow?"),
    ("备用机械键盘用的是静音红轴配列。", "What switches are on my spare mechanical keyboard?"),
    ("医疗急救箱里的退烧药和创可贴放在卧室衣柜顶层。", "Where is the home first-aid kit stored?"),
    ("新员工入职第一周需要完成信息安全合规培训。", "What training must new hires complete during their first week?"),
    ("冬季取暖的地暖温控器通常设定在二十一度。", "What temperature is the floor heating thermostat set to in winter?"),
    ("核心支付服务的日志保留周期为一百八十天。", "How long are core payment service logs retained?"),
    ("我习惯用番茄工作法每专注二十五分钟休息五分钟。", "What time management technique do I use for focused work?"),
    ("家里的扫地机器人设定在工作日中午十二点半自动清扫。", "When does the robot vacuum run automatically?"),
    ("海外服务器镜像加速地址配置在构建脚本的环境变量里。", "Where is the overseas mirror URL configured for builds?"),
    ("每年清明节全家都会回老家绍兴扫墓聚餐。", "Where does my family gather every Qingming Festival?"),
    ("审计日志导出格式要求使用带时间戳的压缩JSONL文件。", "What file format is required when exporting audit logs?"),
    ("公司健身房的储物柜密码是我自己设的四位数字。", "What kind of lock is on the office gym locker?"),
    ("语音会议时默认使用降噪头戴式耳机以减少背景杂音。", "What audio gear do I use for voice meetings to cut background noise?"),
    ("重要财务表格每周五下班前都会加密备份到冷存储硬盘。", "How are important financial spreadsheets backed up before the weekend?"),
    ("项目里禁止在生产分支直接强制推送覆盖提交历史。", "What Git action is forbidden on the production branch?"),
    ("我喜欢在雨天听爵士钢琴曲写代码。", "What music do I enjoy listening to while coding on rainy days?"),
    ("跨部门需求评审会固定在双周三下午三点召开。", "When is the biweekly cross-department requirements review held?"),
]

# 50 English notes queried in Chinese
EN_NOTES_ZH_QUERIES = [
    ("Production Kubernetes nodes run Ubuntu 24.04 LTS on ARM64 instances.", "生产环境Kubernetes节点运行什么操作系统和架构？"),
    ("My passport renewal reminder is set for six months before expiry in March 2029.", "我的护照续签提醒设置在什么时候？"),
    ("The balcony herb garden grows rosemary, basil, and mint.", "阳台香草园里种了哪些植物？"),
    ("Team sprint retrospectives happen every second Friday at 4 PM.", "团队迭代复盘会安排在什么时候？"),
    ("Backup SSH private keys are stored offline on an encrypted YubiKey.", "备用SSH私钥离线保存在哪里？"),
    ("I prefer dark roast Ethiopian beans for morning espresso.", "我早上做意式浓缩偏好什么咖啡豆？"),
    ("Quarterly security penetration tests are conducted by an external vendor.", "每季度的安全渗透测试由谁来执行？"),
    ("The garage freezer stores homemade dumplings on the top shelf.", "车库冰柜最上层放着什么食物？"),
    ("CI pipelines fail automatically if Rust clippy emits any warning.", "如果Rust clippy出现警告，CI流水线会怎么处理？"),
    ("My dental hygienist appointment is scheduled every six months.", "我每隔多久预约一次洗牙检查？"),
    ("User telemetry is stripped of IP addresses before entering analytics.", "用户遥测数据进入分析前会脱敏什么字段？"),
    ("The living room air purifier filter is vacuumed on the first of each month.", "客厅空气净化器滤网每个月几号清理？"),
    ("I keep spare laptop USB-C chargers inside the travel backpack pocket.", "备用笔记本USB-C充电器放在哪里？"),
    ("Database schema migrations must always include a reversible rollback script.", "数据库结构迁移必须包含什么脚本？"),
    ("My running shoes are replaced after logging 600 kilometers.", "我的跑鞋跑满多少公里需要更换？"),
    ("Staging SSL certificates renew automatically via Let's Encrypt ACME.", "测试环境SSL证书是如何自动续期的？"),
    ("The guest bedroom thermostat stays at 19 degrees Celsius overnight.", "客房恒温器夜间保持在多少摄氏度？"),
    ("I prefer concise bullet points over lengthy prose in design documents.", "我在设计文档中偏好哪种写作风格？"),
    ("All public API endpoints enforce strict rate limiting per tenant key.", "所有公开API接口按什么维度执行限流？"),
    ("My bicycle tire pressure should be pumped to 85 PSI before long rides.", "长途骑行前自行车胎压应该打到多少？"),
    ("Invoice PDFs are automatically named with YYYY-MM and vendor code.", "发票PDF文件按什么命名规则归档？"),
    ("Our golden retriever gets a bath every two weeks on Sunday afternoon.", "家里的金毛犬每隔多久洗一次澡？"),
    ("Feature flags for billing changes require two-person sign-off.", "涉及计费变更的功能开关需要几人审批？"),
    ("The home NAS runs RAID-5 across four 8TB enterprise drives.", "家里的NAS硬盘阵列是什么配置？"),
    ("I take vitamin D supplements after breakfast during winter months.", "冬天早饭后我会补充什么维生素？"),
    ("Error logs never include raw authorization headers or bearer tokens.", "错误日志中绝对不能记录哪些敏感信息？"),
    ("The kitchen compost bin is emptied into the garden every Tuesday.", "厨房厨余堆肥桶每周几倒进花园？"),
    ("Mobile builds are signed on an isolated macOS runner with hardware keys.", "移动端安装包是在什么环境里签名的？"),
    ("My favorite reading spot is the armchair beside the east window.", "我最喜欢坐在家里哪个位置看书？"),
    ("Alert fatigue reviews prune noisy monitors at the end of each quarter.", "告警疲劳复盘多久清理一次噪声监控？"),
    ("The study desk lamp uses a 4000K warm-neutral bulb for evening work.", "书房台灯晚上工作用的是多少色温的灯泡？"),
    ("Customer support tickets tagged P0 must receive a human reply within 15 minutes.", "标记为P0的客户工单要求多少分钟内人工响应？"),
    ("I always pack noise-cancelling earbuds and a sleep mask for red-eye flights.", "坐红眼航班时我一定会带哪两样东西？"),
    ("Automated database backups are verified monthly via full restore drills.", "自动化数据库备份多久做一次完整恢复演练？"),
    ("The attic storage boxes are labeled with QR codes linked to an inventory note.", "阁楼储物箱是如何做标签和清点记录的？"),
    ("Code coverage on payment calculation modules must remain above 90 percent.", "支付计算模块的代码覆盖率要求高于多少？"),
    ("I brew green tea at 80 degrees Celsius to avoid bitterness.", "我冲泡绿茶的水温控制是多少度以免发苦？"),
    ("On-call handovers take place every Monday at 9:30 AM local time.", "值班交接固定在每周几几点进行？"),
    ("The garden sprinkler system skips watering automatically when rain is forecast.", "花园自动喷灌系统在什么天气会自动跳过浇水？"),
    ("Legacy REST v1 endpoints are frozen and accept security patches only.", "旧版REST v1接口目前处于什么维护状态？"),
    ("My spare car key fob is stored inside a Faraday pouch in the study.", "我的备用车钥匙放在什么屏蔽袋里？"),
    ("Release changelogs are generated directly from conventional commit subjects.", "版本更新日志是从什么内容直接生成的？"),
    ("I prefer aisle seats on flights longer than four hours.", "超过四小时的航班我偏好靠过道还是靠窗座位？"),
    ("Docker images are scanned with Trivy for critical CVEs before pushing.", "Docker镜像推送前用什么工具扫描高危漏洞？"),
    ("The pantry rice container holds ten kilograms of northeastern jasmine rice.", "厨房米桶里装的是多少公斤什么大米？"),
    ("Architecture decision records live under docs/adr with sequential numbers.", "架构决策记录存放在哪个目录？"),
    ("My guitar strings are phosphor bronze light gauge.", "我的吉他弦用的是什么材质和规格？"),
    ("Canary deployments route five percent of traffic for thirty minutes first.", "金丝雀发布先切多少比例流量观察多久？"),
    ("I back up family photos to both a local drive and an encrypted cloud vault.", "家庭照片采用了哪两种方式双备份？"),
    ("Weekly grocery shopping happens Saturday morning at the farmers market.", "每周采购生鲜通常在什么时候去哪里买？"),
]


def digest(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def generate():
    notes, cases = [], []
    for idx, (body, query) in enumerate(ZH_NOTES_EN_QUERIES):
        key = digest(["v4cl", "zh_to_en", idx, body])[:15]
        notes.append({"key": key, "title": f"Memo ZH-{idx+1:02}", "body": body, "scope": "global",
                      "status": "active", "created": "2026-01-15T08:00:00Z", "aliases": []})
        cases.append({"id": f"V4CL-{idx+1:03}", "language": "zh_to_en", "query": query,
                      "target": key, "expected": body, "context": "", "project": None, "bot": None})
    for idx, (body, query) in enumerate(EN_NOTES_ZH_QUERIES):
        key = digest(["v4cl", "en_to_zh", idx, body])[:15]
        notes.append({"key": key, "title": f"Memo EN-{idx+1:02}", "body": body, "scope": "global",
                      "status": "active", "created": "2026-01-15T08:00:00Z", "aliases": []})
        cases.append({"id": f"V4CL-{50+idx+1:03}", "language": "en_to_zh", "query": query,
                      "target": key, "expected": body, "context": "", "project": None, "bot": None})
    assert len(cases) == 100
    return {"seed": SEED, "notes": notes, "cases": cases}


FROZEN = digest(generate())
