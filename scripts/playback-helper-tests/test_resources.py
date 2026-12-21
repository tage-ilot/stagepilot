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
sys.path.insert(0, os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper"))
import helper_resources_common as common  # noqa: E402
import playback_library as pl  # noqa: E402

pl.log.addHandler(logging.NullHandler())
KEY = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE"
CANARY = "CANARY-key-must-never-reach-a-health-answer-0123456789"


class LibraryCore(common.CoreTests):
    m = pl


class LibrarySoak(common.SoakTests):
    HELPER_DIR = os.path.abspath(os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper"))
    MODULE = "playback_library"
    SETUP = ''
    PROBE = "/"


class RestartEndpoint(unittest.TestCase):
    """POST /restart on the Library Link: signed like /update, 202 / 401 / 409 / 429, and health says what it should."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        saved = (dict(pl.CFG), pl.THROTTLE, pl.RES)
        self.addCleanup(lambda: (pl.CFG.clear(), pl.CFG.update(saved[0]), setattr(pl, "THROTTLE", saved[1]), setattr(pl, "RES", saved[2])))
        pl.CFG.clear()
        pl.CFG.update(pl.DEFAULTS)
        pl.CFG["key"] = KEY
        pl.THROTTLE = pl.FailureThrottle()
        self.fake = common.FakeServer()
        pl.RES = pl.Resources()
        pl.RES.configure(os.path.join(self.tmp.name, "config.json"))
        pl.RES.server = self.fake
        pl.RES.exit = lambda code: None
        self.server = pl.Server(("127.0.0.1", 0), pl.Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(lambda: (self.server.shutdown(), self.server.server_close()))
        self.state = os.path.join(self.tmp.name, pl.RESTART_STATE_NAME)

    def call(self, method="POST", path="/restart", body=b"", sign=True, key=KEY, stamp=None, signed_method=None, signed_body=None):
        stamp = str(int(time.time())) if stamp is None else str(stamp)
        headers = {"Content-Length": str(len(body))} if method == "POST" else {}
        if sign:
            covered = body if signed_body is None else signed_body
            headers.update({"X-PBL-Time": stamp, "X-PBL-Sig": pl.sign(key, path, stamp, signed_method or method, covered if (signed_method or method) == "POST" else None)})
        conn = http.client.HTTPConnection("127.0.0.1", self.server.server_address[1], timeout=10)
        try:
            conn.request(method, path, body=body if method == "POST" else None, headers=headers)
            r = conn.getresponse()
            return r.status, json.loads(r.read() or b"null"), dict(r.getheaders())
        finally:
            conn.close()

    def assert_nothing_happened(self):
        self.assertFalse(self.fake.down.wait(0.8), "the helper must not stop")
        self.assertFalse(os.path.exists(self.state))
        self.assertIsNone(pl.RES.last)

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

    def test_a_helper_without_a_usable_key_takes_no_restart(self):
        pl.CFG["key"] = ""
        self.assertEqual(self.call(sign=False)[0], 401)
        self.assert_nothing_happened()

    def test_a_request_with_a_body_is_refused(self):
        self.assertEqual(self.call(body=b"{}")[0], 413)
        self.assert_nothing_happened()

    def test_not_from_outside_the_local_network(self):
        with mock.patch.object(pl, "peer_is_private", return_value=False):
            self.assertEqual(self.call()[0], 403)
        self.assert_nothing_happened()

    def test_busy_while_a_lyrics_bus_step_or_a_remote_switch_runs(self):
        for lock, words in ((pl.LYRICS.flight, "Lyrics Bus"), (pl.REMOTE.flight, "Remote Connections"), (pl.UPDATE_LOCK, "update")):
            lock.acquire()
            try:
                code, answer, _ = self.call()
            finally:
                lock.release()
            self.assertEqual((code, answer["error"]), (409, "busy"))
            self.assertIn(words, answer["message"])
        self.assert_nothing_happened()

    def test_a_second_restart_within_thirty_seconds_is_429(self):
        self.assertEqual(self.call()[0], 202)
        code, answer, headers = self.call()
        self.assertEqual(code, 429)
        self.assertIn("Retry-After", headers)

    def test_a_get_or_other_method_is_not_a_restart(self):
        self.assertEqual(self.call(method="GET", sign=True)[0], 404)
        self.assertEqual(self.call(method="PUT", sign=False)[0], 405)
        self.assert_nothing_happened()

    def test_only_the_signed_health_has_the_resources(self):
        code, bare, _ = self.call(method="GET", path="/health", sign=False)
        self.assertEqual(code, 200)
        self.assertEqual(bare, {"ok": True, "name": "playback-library", "version": pl.__version__, "auth": "required", "restart": 1})
        code, signed, _ = self.call(method="GET", path="/health")
        self.assertEqual(code, 200)
        self.assertEqual(signed["restart"], 1)
        self.assertEqual(set(signed["resources"]), {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart"})

    def test_health_never_carries_the_key_or_a_path(self):
        pl.CFG["key"] = CANARY + "0123456789012345678901234567890"
        code, signed, _ = self.call(method="GET", path="/health", key=pl.CFG["key"])
        text = json.dumps(signed["resources"])
        self.assertNotIn(CANARY, text)
        self.assertNotIn(self.tmp.name, text)
        self.assertNotIn("/", text.replace("T", "").replace("-", "").replace(":", "").replace("Z", ""), "no path in the resources")


if __name__ == "__main__":
    unittest.main()
