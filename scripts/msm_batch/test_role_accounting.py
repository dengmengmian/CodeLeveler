"""Negative controls for attribution in read-only role accounting."""
import contextlib
import sqlite3
import unittest

from engine import isolated
from gateway import database_rows, reconciliation


def fixture(path, key, bot):
    with contextlib.closing(sqlite3.connect(path)) as db, db:
        db.executescript("""
            CREATE TABLE model_requests(id,session_id,turn_id,agent_id,kind,provider,model,
                input_tokens,output_tokens,cached_input_tokens,reasoning_tokens,provider_request_id,
                cost_usd_micros,error_kind,retry_count,created_at,latency_ms,ttft_ms,estimated_tokens);
            CREATE TABLE session_identities(session_id,kind,identity_id);
            CREATE TABLE turns(id,session_id,ordinal);
            INSERT INTO turns VALUES ('T','shared',1);
        """)
        if bot:
            db.execute("INSERT INTO session_identities VALUES ('shared','bot',?)", (bot,))
        db.execute("""INSERT INTO model_requests VALUES
                    (?, 'shared', 'T', 'child', 'round', 'p', 'm', 42, 3, 0, 0, ?,
                     NULL, NULL, 0, 't', 9, 1, NULL)""", (key, key))


class RoleAccountingTests(unittest.TestCase):
    def test_ledger_keeps_owner_source_worker_child_and_automation_separate(self):
        with isolated() as (root, env):
            home = root / "msm/home/.leveler"
            bots = home / "bots"
            bots.mkdir()
            for key, bot in (("a", "alpha"), ("b", "alpha"), ("c", "beta"), ("d", None)):
                fixture(home / f"{key}.db", key, bot)
            with contextlib.closing(sqlite3.connect(bots / "bots.db")) as db, db:
                db.executescript("""
                    CREATE TABLE bot_workers(id,bot_id,task_id,session_id,session_source);
                    CREATE TABLE bot_worker_attempts(attempt_id,worker_id,turn_ordinal);
                    CREATE TABLE bot_automation_runs(id,bot_id,task_id,session_id,session_source);
                    INSERT INTO bot_worker_attempts VALUES ('old','W',0),('new','W',1);
                """)
                db.execute("INSERT INTO bot_workers VALUES ('W','alpha','A','shared',?)",
                           (str(home / "a.db"),))
                db.execute("INSERT INTO bot_automation_runs VALUES ('R','alpha','B','shared',?)",
                           (str(home / "b.db"),))
                for k in ("c", "d"):
                    db.execute("INSERT INTO bot_workers VALUES ('wrong','alpha','x','shared',?)",
                               (str(home / f"{k}.db"),))
            rows = database_rows(root)
            events = [dict(request_id=f"req-{key}", attempt_id=i, local_id=key,
                           external_request_id="same", input_tokens=42, output_tokens=3,
                           cached_input_tokens=0, reasoning_tokens=0)
                      for i, key in enumerate("abcd", 1)]
            report = reconciliation(events, rows)
            self.assertEqual(len(report["matches"]), 4)
            self.assertEqual([event["bot_id"] for event in events], ["alpha","alpha","beta",None])
            self.assertEqual([event["agent_id"] for event in events], ["child"] * 4)
            self.assertEqual([event["worker_id"] for event in events], ["W",None,None,None])
            self.assertEqual([event["task_id"] for event in events], ["A","B",None,None])
            self.assertEqual([event["automation_run_id"] for event in events], [None,"R",None,None])
            self.assertEqual(events[0]["worker_attempt_id"], "new")
            self.assertEqual(events[0]["attempt_id"], 1)
            self.assertNotIn(str(root), str(events))

    def test_ambiguous_work_cannot_override_a_session_or_duplicate_a_charge(self):
        with isolated() as (root, env):
            home = root / "msm/home/.leveler"
            path = home / "state.db"
            fixture(path, "k", "owner")
            (home / "bots").mkdir()
            with contextlib.closing(sqlite3.connect(home / "bots/bots.db")) as db, db:
                db.execute("CREATE TABLE bot_workers(id,bot_id,task_id,session_id,session_source)")
                db.executemany("INSERT INTO bot_workers VALUES (?,'owner','T','shared',?)",
                               [(key, str(path)) for key in ("x","y")])
            row, = database_rows(root)
            self.assertEqual(row["bot_id"], "owner")
            self.assertIsNone(row["worker_id"])
            self.assertTrue(row["ambiguous_owner"])

    def test_group_task_and_worker_cost_inherit_only_the_recorded_origin(self):
        with isolated() as (root, _):
            home = root / "msm/home/.leveler"
            path = home / "state.db"
            fixture(path, "k", "owner")
            (home / "bots").mkdir()
            with contextlib.closing(sqlite3.connect(home / "bots/bots.db")) as db, db:
                db.executescript("""
                    CREATE TABLE bot_workers(id,bot_id,task_id,session_id,session_source);
                    CREATE TABLE bot_tasks(id,bot_id,execution_session_id,execution_session_source);
                    CREATE TABLE bot_group_conversations(id,group_id,source_id);
                    CREATE TABLE bot_group_conversation_members(conversation_id,source_id,session_id,bot_id);
                    CREATE TABLE bot_automation_worker_usage(worker_id,run_id);
                    CREATE TABLE bot_automation_runs(id,bot_id,task_id,session_id,session_source);
                """)
                db.execute("INSERT INTO bot_tasks VALUES ('T','owner','shared',?)", (str(path),))
                db.execute("INSERT INTO bot_group_conversations VALUES ('V','G',?)", (str(path),))
                db.execute("INSERT INTO bot_group_conversation_members VALUES ('V',?,'shared','owner')",
                           (str(path),))
            row, = database_rows(root)
            self.assertEqual((row["task_id"], row["group_id"], row["conversation_id"]), ("T","G","V"))
            worker = home / "worker.db"
            fixture(worker, "child", "owner")
            with contextlib.closing(sqlite3.connect(home / "bots/bots.db")) as db, db:
                db.execute("INSERT INTO bot_workers VALUES ('W','owner','T','shared',?)", (str(worker),))
                db.execute("INSERT INTO bot_automation_runs VALUES ('R','owner','T','shared',?)",
                           (str(path),))
                db.execute("INSERT INTO bot_automation_worker_usage VALUES ('W','R')")
            child, = [r for r in database_rows(root) if r["id"] == "child"]
            self.assertEqual((child["task_id"], child["automation_run_id"]), ("T","R"))
            self.assertIsNone(child["conversation_id"])
