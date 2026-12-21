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
sys.path.insert(0, os.path.join(HERE, "..", "..", "crates", "stagepilot-propresenter", "assets", "propresenter-link"))
import helper_resources_common as common  # noqa: E402
import propresenter_link as ppl  # noqa: E402

ppl.log.addHandler(logging.NullHandler())
KEY = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE"
CANARY = "CANARY-key-must-never-reach-a-health-answer-0123456789"


class ProPresenterCore(common.CoreTests):
    m = ppl


class ProPresenterSoak(common.SoakTests):
    HELPER_DIR = os.path.abspath(os.path.join(HERE, "..", "..", "crates", "stagepilot-propresenter", "assets", "propresenter-link"))
    MODULE = "propresenter_link"
    SETUP = "m.CFG.update(allow_loopback=True, key='')"
    PROBE = "/health"


class RestartEndpoint(unittest.TestCase):
    """POST /restart on the ProPresenter Link: signed like /update, 202 / 401 / 409 / 429, and health says what it should."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        saved = (dict(ppl.CFG), ppl.THROTTLE, ppl.RES, ppl.FOLDER)
        self.addCleanup(lambda: (ppl.CFG.clear(), ppl.CFG.update(saved[0]), setattr(ppl, "THROTTLE", saved[1]), setattr(ppl, "RES", saved[2]),
                                 setattr(ppl, "FOLDER", saved[3])))
        ppl.CFG.clear()
        ppl.CFG.update(ppl.DEFAULTS)
        ppl.CFG.update(key=KEY, allow_loopback=True, data_folder=self.tmp.name)
        ppl.FOLDER = ppl.Folder(self.tmp.name)
        ppl.THROTTLE = ppl.FailureThrottle()
        self.fake = common.FakeServer()
        ppl.RES = ppl.Resources()
        ppl.RES.configure(os.path.join(self.tmp.name, "config.json"))
        ppl.RES.server = self.fake
        ppl.RES.exit = lambda code: None
        self.server = ppl.Server(("127.0.0.1", 0), ppl.Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(lambda: (self.server.shutdown(), self.server.server_close()))
        self.state = os.path.join(self.tmp.name, ppl.RESTART_STATE_NAME)

    def call(self, method="POST", path="/restart", body=b"", sign=True, key=KEY, stamp=None, signed_method=None, signed_body=None):
        stamp = str(int(time.time())) if stamp is None else str(stamp)
        headers = {"Content-Length": str(len(body))} if method in ("POST", "PUT") else {}
        if sign:
            m = signed_method or method
            covered = body if signed_body is None else signed_body
            headers.update({"X-PPL-Time": stamp, "X-PPL-Sig": ppl.sign(key, path, stamp, m, covered if m in ("POST", "PUT") else None)})
        conn = http.client.HTTPConnection("127.0.0.1", self.server.server_address[1], timeout=10)
        try:
            conn.request(method, path, body=body if method in ("POST", "PUT") else None, headers=headers)
            r = conn.getresponse()
            return r.status, json.loads(r.read() or b"null"), dict(r.getheaders())
        finally:
            conn.close()

    def assert_nothing_happened(self):
        self.assertFalse(self.fake.down.wait(0.8), "the helper must not stop")
        self.assertFalse(os.path.exists(self.state))
        self.assertIsNone(ppl.RES.last)

    def test_a_signed_empty_post_answers_202_and_stops_the_server_half_a_second_later(self):
        started = time.time()
        code, answer, _ = self.call()
        self.assertEqual((code, answer), (202, {"restarting": True}))
        self.assertTrue(self.fake.down.wait(3))
        self.assertGreaterEqual(time.time() - started, 0.4)
        with open(self.state) as f:
            self.assertEqual(json.load(f)["last"]["reason"], "restart requested")

    def test_unsigned_or_badly_signed_is_refused_with_no_side_effect(self):
        for label, kw in (("unsigned", dict(sign=False)), ("another key", dict(key="x" * 40)), ("signed as a GET", dict(signed_method="GET")),
                          ("a body hash that is not the empty one", dict(signed_body=b"x")), ("an old time", dict(stamp=int(time.time()) - 3600))):
            code, answer, _ = self.call(**kw)
            self.assertEqual(code, 401, (label, answer))
        self.assert_nothing_happened()

    def test_a_request_with_a_body_is_refused(self):
        self.assertEqual(self.call(body=b"{}")[0], 413)
        self.assert_nothing_happened()

    def test_not_from_outside_the_local_network(self):
        with mock.patch.object(ppl, "peer_is_private", return_value=False):
            self.assertEqual(self.call()[0], 403)
        self.assert_nothing_happened()

    def test_busy_while_a_song_is_added_or_a_screen_script_runs(self):
        ppl.IMPORT_LOCK.acquire()
        try:
            code, answer, _ = self.call()
        finally:
            ppl.IMPORT_LOCK.release()
        self.assertEqual((code, answer["error"]), (409, "busy"))
        ppl.SCRIPT_RUNS[0] += 1
        try:
            self.assertEqual(self.call()[0], 409)
        finally:
            ppl.SCRIPT_RUNS[0] -= 1
        ppl.UPDATE_LOCK.acquire()
        try:
            self.assertEqual(self.call()[0], 409)
        finally:
            ppl.UPDATE_LOCK.release()
        self.assert_nothing_happened()

    def test_a_running_screen_script_is_counted_while_it_runs(self):
        seen = []

        def fake_run(argv, **kw):
            seen.append(ppl.SCRIPT_RUNS[0])
            raise OSError("no osascript here")
        with mock.patch.object(ppl.subprocess, "run", fake_run), mock.patch.object(ppl, "script_path", lambda name: name):
            with self.assertRaises(ppl.Refused):
                ppl.run_script("x.applescript", [], 5)
        self.assertEqual((seen, ppl.SCRIPT_RUNS[0]), ([1], 0))

    def test_a_second_restart_within_thirty_seconds_is_429(self):
        self.assertEqual(self.call()[0], 202)
        code, answer, headers = self.call()
        self.assertEqual(code, 429)
        self.assertIn("Retry-After", headers)

    def test_other_methods_are_not_a_restart(self):
        self.assertEqual(self.call(method="GET")[0], 404)
        self.assertEqual(self.call(method="PUT", body=b"")[0], 403)
        self.assert_nothing_happened()

    def test_only_the_signed_health_has_the_resources(self):
        code, bare, _ = self.call(method="GET", path="/health", sign=False)
        self.assertEqual(code, 200)
        self.assertEqual(bare, {"ok": True, "name": "propresenter-link", "version": ppl.__version__, "auth": "required", "restart": 1})
        code, signed, _ = self.call(method="GET", path="/health")
        self.assertEqual(code, 200)
        self.assertEqual(signed["restart"], 1)
        self.assertEqual(set(signed["resources"]), {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart"})

    def test_health_never_carries_the_key_or_a_path(self):
        ppl.CFG["key"] = CANARY + "0123456789012345678901234567890"
        code, signed, _ = self.call(method="GET", path="/health", key=ppl.CFG["key"])
        text = json.dumps(signed["resources"])
        self.assertNotIn(CANARY, text)
        self.assertNotIn(self.tmp.name, text)


if __name__ == "__main__":
    unittest.main()
