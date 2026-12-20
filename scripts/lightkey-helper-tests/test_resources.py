import http.client
import json
import logging
import os
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

sys.dont_write_bytecode = True      # never leave a __pycache__ inside the helper folder: it is a bundle of plain files
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, ".."))
sys.path.insert(0, os.path.join(HERE, "..", "..", "crates", "stagepilot-lights", "assets", "lightkey-helper"))
import helper_resources_common as common  # noqa: E402
import lightkey_api as lk  # noqa: E402

lk.log.addHandler(logging.NullHandler())
CANARY = "CANARY-secret-must-never-reach-a-health-answer-0123456789"


class LightkeyCore(common.CoreTests):
    m = lk


class LightkeySoak(common.SoakTests):
    HELPER_DIR = os.path.abspath(os.path.join(HERE, "..", "..", "crates", "stagepilot-lights", "assets", "lightkey-helper"))
    MODULE = "lightkey_api"
    SETUP = ''
    PROBE = "/"


class RestartEndpoint(unittest.TestCase):
    """POST /restart on the Lightkey helper. It has no key (its /update is not signed with one either): the gate is the local network and
    the interface allow-list, exactly as for /update."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        saved = (dict(lk.CFG), lk.RES, lk.REC.active)
        self.addCleanup(lambda: (lk.CFG.clear(), lk.CFG.update(saved[0]), setattr(lk, "RES", saved[1]), setattr(lk.REC, "active", saved[2])))
        lk.CFG.clear()
        lk.CFG.update(lk.DEFAULTS)
        self.fake = common.FakeServer()
        lk.RES = lk.Resources()
        lk.RES.configure(os.path.join(self.tmp.name, "config.json"))
        lk.RES.server = self.fake
        lk.RES.exit = lambda code: None
        self.server = lk.Server(("127.0.0.1", 0), lk.Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(lambda: (self.server.shutdown(), self.server.server_close()))
        self.state = os.path.join(self.tmp.name, lk.RESTART_STATE_NAME)

    def call(self, method="POST", path="/restart", body=b""):
        conn = http.client.HTTPConnection("127.0.0.1", self.server.server_address[1], timeout=10)
        try:
            conn.request(method, path, body=body if method == "POST" else None, headers={"Content-Length": str(len(body))} if method == "POST" else {})
            r = conn.getresponse()
            return r.status, json.loads(r.read() or b"null"), dict(r.getheaders())
        finally:
            conn.close()

    def assert_nothing_happened(self):
        self.assertFalse(self.fake.down.wait(0.8), "the helper must not stop")
        self.assertFalse(os.path.exists(self.state))
        self.assertIsNone(lk.RES.last)

    def test_a_post_from_the_local_network_answers_202_and_stops_the_server_half_a_second_later(self):
        started = time.time()
        code, answer, _ = self.call()
        self.assertEqual((code, answer), (202, {"restarting": True}))
        self.assertTrue(self.fake.down.wait(3))
        self.assertGreaterEqual(time.time() - started, 0.4)
        with open(self.state) as f:
            self.assertEqual(json.load(f)["last"]["reason"], "restart requested")

    def test_not_from_outside_the_local_network(self):
        with mock.patch.object(lk, "peer_is_private", return_value=False):
            self.assertEqual(self.call()[0], 403)
        self.assert_nothing_happened()

    def test_not_on_an_interface_the_helper_does_not_answer_on(self):
        with mock.patch.object(lk, "_allowed_ips", return_value={"10.9.9.9"}):
            self.assertEqual(self.call()[0], 403)
        self.assert_nothing_happened()

    def test_a_request_with_a_body_is_refused(self):
        self.assertEqual(self.call(body=b"{}")[0], 413)
        self.assert_nothing_happened()

    def test_busy_while_a_take_is_recorded(self):
        lk.REC.active = {"name": "x", "t0": 0, "events": [], "fixtures": []}
        code, answer, _ = self.call()
        self.assertEqual((code, answer["error"]), (409, "busy"))
        self.assertIn("recorded", answer["message"])
        self.assert_nothing_happened()

    def test_busy_while_an_update_is_installed(self):
        lk.UPDATE_LOCK.acquire()
        try:
            self.assertEqual(self.call()[0], 409)
        finally:
            lk.UPDATE_LOCK.release()
        self.assert_nothing_happened()

    def test_a_second_restart_within_thirty_seconds_is_429(self):
        self.assertEqual(self.call()[0], 202)
        code, answer, headers = self.call()
        self.assertEqual(code, 429)
        self.assertIn("Retry-After", headers)

    def test_the_health_has_the_resources_and_never_a_secret(self):
        code, health, _ = self.call(method="GET", path="/health")
        self.assertEqual(code, 200)
        self.assertEqual(health["restart"], 1)
        self.assertEqual(set(health["resources"]), {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart"})
        lk.CFG["allowed_local_ips"] = [CANARY]
        text = json.dumps(self.call(method="GET", path="/health")[1]["resources"])
        self.assertNotIn(CANARY, text)
        self.assertNotIn(self.tmp.name, text)


if __name__ == "__main__":
    unittest.main()
