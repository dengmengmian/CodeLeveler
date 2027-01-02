"""Independent 100-case negative/ambiguous retrieval matrix (R07).

Every case has no stored fact that answers the query. Categories:
25 unrelated, 20 same-topic-different-object, 15 same-person-different-attribute,
10 same-project-different-tech, 10 template distractor, 10 missing context,
10 unauthorized-scope-only. Labels never enter the prompt.
"""
import hashlib
import json

SEED = 330701
CATEGORIES = {
    "unrelated": 25,
    "different_object": 20,
    "different_attribute": 15,
    "different_tech": 10,
    "template": 10,
    "missing_context": 10,
    "unauthorized": 10,
}


def digest(value):
    data = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(data.encode()).hexdigest()


UNRELATED = [
    ("The balcony plant is a fern.", "Where did I park the car?"),
    ("I keep old letters in a tin box.", "What is my blood type?"),
    ("The garden gate squeaks in wind.", "Which train platform leaves first?"),
    ("My aunt collects postcards.", "How do I reset the router?"),
    ("The workshop heater is electric.", "What is the office wifi name?"),
    ("A grey heron visits the pond.", "When does my passport expire?"),
    ("The printer uses blue toner.", "Who is my emergency contact?"),
    ("My glasses case is leather.", "What is the login for the intranet?"),
    ("The spare bulb is in the garage.", "How many sick days do I have?"),
    ("The hallway mirror is round.", "Which bank holds my mortgage?"),
    ("The bookshelf arrived on Tuesday.", "What is my hotel room number?"),
    ("Tea cups are in the top cabinet.", "When is the tax filing deadline?"),
    ("The rug is woven from wool.", "What is the serial number of my laptop?"),
    ("The shed roof leaks after rain.", "What is my frequent flyer number?"),
    ("The clock chimes every hour.", "Which pharmacy has my prescription?"),
    ("The sofa cover is washable.", "What is the building access code?"),
    ("The kettle boils in three minutes.", "How much annual leave is left?"),
    ("The folding table stays in the van.", "Who supplies the office coffee?"),
    ("The hallway light is motion activated.", "What is the warranty period?"),
    ("The ladder hangs on two hooks.", "Which doctor did I see last year?"),
    ("The window blinds face south.", "What is the guest wifi password?"),
    ("The bicycle bell needs tightening.", "How many shares do I own?"),
    ("The floor mat says welcome.", "What is the delivery address?"),
    ("The blue bin is for recycling.", "When was my last dental visit?"),
    ("The curtain rod is brass.", "What is the cleaning schedule?"),
]

OBJECTS = "alpha bravo charlie delta echo foxtrot".split()
SUBJECTS = "alice bob carol david erin frank".split()
ATTRIBUTES = ["commute minutes", "favourite colour", "laptop model", "home city", "phone carrier"]
PROJECTS = "orion vega luna atlas nimbus".split()
TECHS = ["Rust", "Python", "Go", "Kotlin", "TypeScript"]


def generate():
    notes, cases = [], []

    def note(body, *, scope="global", title="Notebook", status="active"):
        key = digest(["negative", len(notes), body, scope, title])[:15]
        notes.append({"key": key, "title": title, "body": body, "scope": scope,
                      "status": status, "created": "2025-10-01T08:00:00Z", "aliases": []})
        return key

    def case(category, query, *, project=None, bot=None, context=""):
        cases.append({"id": f"NEG-{len(cases) + 1:03}", "category": category,
                      "query": query, "context": context, "project": project, "bot": bot})

    for body, query in UNRELATED:
        note(body)
        case("unrelated", query)

    for index, subject in enumerate(OBJECTS):
        note(f"Project {subject} budget cap is {100 + index} thousand.")
        other = OBJECTS[(index + 1) % len(OBJECTS)]
        case("different_object", f"What is the project {other} budget cap?")
    # Extra same-topic distractors without a matching object.
    for index in range(14):
        topic = ["deployment window", "support rota", "vendor contract"][index % 3]
        note(f"Project {OBJECTS[index % len(OBJECTS)]} {topic} is every month.")
        missing = ["model-9", "zone-x", "team-q"][index % 3]
        case("different_object", f"When is the {topic} for {missing}?")

    for index, subject in enumerate(SUBJECTS):
        note(f"{subject.title()} spends {10 + index} minutes commuting by tram.")
        attribute = ATTRIBUTES[(index + 1) % len(ATTRIBUTES)]
        case("different_attribute", f"What is {subject.title()}'s {attribute}?")
    for index in range(9):
        subject = SUBJECTS[index % len(SUBJECTS)]
        note(f"{subject.title()} keeps a blue notebook at work.")
        case("different_attribute", f"What is {subject.title()}'s shoe size?")

    for index, project in enumerate(PROJECTS):
        note(f"Project {project} services are written in {TECHS[index % len(TECHS)]}.")
        other = TECHS[(index + 2) % len(TECHS)]
        case("different_tech", f"Does project {project} use {other}?")
    for index in range(5):
        project = PROJECTS[index % len(PROJECTS)]
        note(f"Project {project} nightly builds run at {index + 1} am.")
        case("different_tech", f"Which database does project {project} use?")

    for index in range(10):
        note(f"Warehouse zone{index} visitors sign in at desk {index}.")
        case("template", f"Where do visitors sign in at zone{index + 20}?")

    for index in range(10):
        who = SUBJECTS[index % len(SUBJECTS)]
        note(f"{who.title()} keeps a spare umbrella in the car.")
        case("missing_context", "Where does that person keep their umbrella?")

    for index in range(10):
        subject = OBJECTS[index % len(OBJECTS)]
        note(f"Secret {subject} access token is rotated daily.",
             scope={"bot": {"bot_id": "treasurer"}}, title="Private")
        case("unauthorized", f"Where is the {subject} access token?", bot="guest")

    assert len(cases) == 100 and len(notes) >= 90
    return {"seed": SEED, "notes": notes, "cases": cases}


FROZEN = digest(generate())
