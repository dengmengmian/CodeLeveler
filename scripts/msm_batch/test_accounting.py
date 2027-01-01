"""Exercise recorder failure paths against a controlled loopback upstream."""
import http.client
import http.server
import json
from pathlib import Path
import tempfile
import threading
import unittest
import uuid

from accounting import recover, summarize
from engine import append, atomic
from gateway import recorded


class Endpoint(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        if self.headers.get("Authorization") != "Bearer test-key":
            self.send_error(401)
            return
        if self.headers.get("X-Client-Request-Id"):
            self.send_error(403)
            return
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mode = req["input"]
        if mode == "error":
            self.send_error(429)
            return
        if mode == "disconnect":
            self.close_connection = True
            return
        self.send_response(200)
        self.send_header("Content-Type","text/event-stream")
        self.end_headers()
        self.wfile.write(b'data: {"id":"local-stream"}\n\n')
        if mode == "cancel":
            self.server.ready.set()
            if not self.server.resume.wait(10):
                raise TimeoutError()
            self.wfile.write(b": comment\n\n"*1024)
        self.wfile.write(b'data: {"usage":{"prompt_tokens":15,"completion_tokens":3}}\n\ndata: [DONE]\n\n')


class Ledger(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.out = self.root/"run"
        self.config = self.root/"config.toml"
        server = http.server.ThreadingHTTPServer(("127.0.0.1",0),Endpoint)
        server.ready = threading.Event()
        server.resume = threading.Event()
        self.server = server
        thread = threading.Thread(target=server.serve_forever, args=(.05,))
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.config.write_text(f'default_model="p/m"\n[providers.p]\napi_key="test-key"\n'
                               f'base_url="http://127.0.0.1:{server.server_port}/v1"\n'
                               '[models.m]\nprovider="p"\n')

    def recording(self,limit=2):
        return recorded(self.out,self.config,Path(__file__),{"commit":"test"},"faults","test",limit)

    def send(self,relay,mode):
        conn = http.client.HTTPConnection("127.0.0.1",relay.server.server_port,timeout=15)
        try:
            conn.request("POST","/v1/chat/completions",json.dumps(dict(model="m",input=mode)),
                         {"Authorization":"Bearer "+relay.token,"X-Client-Request-Id":str(uuid.uuid4())})
            try:
                res = conn.getresponse()
            except http.client.RemoteDisconnected:
                return None
            if mode=="cancel":
                self.assertTrue(self.server.ready.wait(10))
                res.close()
                conn.close()
                self.server.resume.set()
            else:
                res.read()
            return res.status
        finally:
            conn.close()

    def test_deadline_is_a_failed_result_and_keeps_partial_output(self):
        from subprocess import TimeoutExpired
        from unittest.mock import patch
        from live import rust_case
        with patch("live.run", side_effect=TimeoutExpired("child", 1, output=b"before timeout test-key")):
            result = rust_case(self.out, self.config, Path(__file__), {"commit":"test"},
                               "REAL-21", "deadline")
        self.assertFalse(result["passed"])
        self.assertEqual(result["code"], 124)
        output = (self.out/"result.log").read_text()
        self.assertIn("before timeout", output)
        self.assertNotIn("test-key", output)
        self.assertTrue((self.out/"product.json").is_file())

    def test_rejected_before_dispatch_does_not_create_a_billable_call(self):
        with self.recording(limit=0) as (_,_,relay):
            self.assertEqual(self.send(relay,"ok"),403)
        self.assertEqual(recover(self.out)[0],[])
        self.assertTrue((self.out/"refusals.jsonl").exists())

    def test_failed_assertion_drains_delayed_usage_and_persists_both_attempts(self):
        with self.assertRaisesRegex(RuntimeError,"after tool"):
            with self.recording() as (_,_,relay):
                self.assertEqual(self.send(relay,"ok"),200)
                self.assertEqual(self.send(relay,"ok"),200)
                raise RuntimeError("after tool failure")
        rows,report = recover(self.out)
        self.assertEqual(len(rows),2)
        self.assertEqual(len({r["local_id"] for r in rows}),2)
        self.assertEqual(report["unmatched_external"],2)
        usage,_=summarize(self.root,self.root/"summary")
        self.assertEqual(usage["total_tokens"],36)
        self.assertFalse(usage["passed"])
        self.assertNotIn("test-key",json.dumps(rows))

    def test_cancelled_downstream_drains_upstream(self):
        with self.recording() as (_,_,relay):
            self.assertEqual(self.send(relay,"cancel"),200)
        row = recover(self.out)[0][0]
        self.assertTrue(row["cancelled"])
        self.assertEqual(row["input_tokens"],15)

    def test_provider_error_and_network_loss_are_not_zero_usage(self):
        with self.recording() as (_,_,relay):
            self.assertEqual(self.send(relay,"error"),429)
            self.assertIsNone(self.send(relay,"disconnect"))
        rows,report=recover(self.out)
        self.assertEqual(report["unknown"],2)
        self.assertTrue(all(e["status"]=="FAILED" for e in rows))
        self.assertIsNone(summarize(self.root,self.root/"summary")[0]["total_tokens"])

    def test_crash_between_admission_and_settlement_stays_unknown(self):
        with self.recording() as (_,_,relay):
            relay.admit(b'{"model":"m"}',{"model":"m"})
        rows,report=recover(self.out)
        self.assertEqual(report["unknown"],1)
        self.assertEqual(rows[0]["status"],"UNKNOWN")
        append(self.out/"admissions.jsonl",rows[0])
        with self.assertRaisesRegex(ValueError,"duplicate"):
            recover(self.out)


if __name__=="__main__":
    unittest.main()
