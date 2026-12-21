"""The tests every helper has to pass for the open-files protection (helper-resources core, AG-22), written once and run by the test
folder of each helper: Library Link, ProPresenter Link, Lightkey helper. A helper's folder subclasses CoreTests (and SoakTests) and names
its module; nothing here starts a real helper except the soak test, which runs one in a child process with 64 files.
Not a test module itself (the name does not start with test_)."""
import errno
import http.client
import json
import os
import plistlib
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock

sys.dont_write_bytecode = True      # never leave a __pycache__ inside a helper folder: it is a bundle of plain files
ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
HELPER_FILES = {
    "playback": os.path.join(ROOT, "crates", "stagepilot-playback", "assets", "playback-helper", "playback_library.py"),
    "propresenter": os.path.join(ROOT, "crates", "stagepilot-propresenter", "assets", "propresenter-link", "propresenter_link.py"),
    "lightkey": os.path.join(ROOT, "crates", "stagepilot-lights", "assets", "lightkey-helper", "lightkey_api.py"),
}
BEGIN, END = "# ===== BEGIN helper-resources core =====", "# ===== END helper-resources core ====="


def wait_for(check, seconds=5.0):
    end = time.time() + seconds
    while time.time() < end:
        if check():
            return True
        time.sleep(0.01)
    return check()


class Clock(object):
    def __init__(self, now=1_800_000_000.0):
        self.now = now

    def __call__(self):
        return self.now


class FakeSock(object):
    def __init__(self):
        self.shut = 0

    def shutdown(self, how):
        self.shut += 1


class FakeResource(object):
    """The `resource` module with a limit that can be told to refuse some values."""
    RLIMIT_NOFILE = 8
    RLIM_INFINITY = -1

    def __init__(self, soft, hard, refuse=(), error=ValueError):
        self.soft, self.hard, self.refuse, self.error, self.calls = soft, hard, set(refuse), error, []

    def getrlimit(self, which):
        return self.soft, self.hard

    def setrlimit(self, which, pair):
        self.calls.append(pair)
        if pair[0] in self.refuse:
            raise self.error("refused")
        self.soft = pair[0]


class FakeServer(object):
    def __init__(self, guard=None):
        self.guard = guard
        self.down = threading.Event()

    def shutdown(self):
        self.down.set()


def core_text(path):
    with open(path, encoding="utf-8") as f:
        text = f.read()
    return text[text.index(BEGIN):text.index(END) + len(END)]


class CoreTests(unittest.TestCase):
    """Subclass and set `m` to the helper module, `Slow` is built from its Handler."""
    m = None

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.state = os.path.join(self.tmp.name, "config.json")

    def resources(self, server=None, clock=None):
        clock = clock or Clock()
        res = self.m.Resources(clock=clock, monotonic=clock)
        res.configure(self.state)
        res.server = server
        res.exit = lambda code: None
        return res

    # ---- the three copies are one copy
    def test_the_core_is_the_same_in_all_three_helpers(self):
        texts = {name: core_text(path) for name, path in HELPER_FILES.items()}
        self.assertEqual(len(set(texts.values())), 1, "the helper-resources core differs between the helpers")

    # ---- 1. more room
    def test_the_limit_is_raised_to_the_most_the_system_allows(self):
        res = FakeResource(256, -1)
        self.assertEqual(self.m.raise_file_limit(res), (256, 10240))
        self.assertEqual(res.calls, [(10240, -1)])
        self.assertEqual(self.m.raise_file_limit(FakeResource(256, 4096)), (256, 4096))      # never above the hard limit

    def test_the_limit_steps_down_when_the_system_refuses(self):
        res = FakeResource(256, -1, refuse=(10240,))
        self.assertEqual(self.m.raise_file_limit(res), (256, 4096))
        res = FakeResource(256, -1, refuse=(10240, 4096), error=OSError)
        self.assertEqual(self.m.raise_file_limit(res), (256, 2048))
        self.assertEqual(res.calls, [(10240, -1), (4096, -1), (2048, -1)])

    def test_a_limit_that_cannot_be_raised_leaves_the_helper_running(self):
        res = FakeResource(256, -1, refuse=(10240, 4096, 2048))
        self.assertEqual(self.m.raise_file_limit(res), (256, 256))                            # kept, no exception
        self.assertEqual(self.m.raise_file_limit(FakeResource(30000, -1)), (30000, 30000))   # already enough: nothing asked
        self.assertIsNone(self.m.raise_file_limit(mock.Mock(getrlimit=mock.Mock(side_effect=OSError), RLIMIT_NOFILE=8)))
        with mock.patch.object(self.m, "resource", None):
            self.assertIsNone(self.m.raise_file_limit())
            self.assertIsNone(self.m.file_limit())

    def test_the_open_files_are_counted(self):
        before = self.m.count_open_files()
        if before is None:
            self.skipTest("no /dev/fd and no /proc/self/fd here")
        with open(os.devnull) as one, open(os.devnull) as two:
            self.assertGreaterEqual(self.m.count_open_files(), before + 2)

    # ---- 3. the cap and the cleaning
    def test_the_cap_closes_the_oldest_idle_connection_and_never_a_busy_one(self):
        clock = Clock(0.0)
        guard = self.m.ConnectionGuard(clock=clock)
        socks = [FakeSock() for _ in range(5)]
        for i, sock in enumerate(socks):
            clock.now = float(i)
            guard.opened(sock)
        guard.set_busy(socks[0], True)                      # the oldest of all is busy
        newest = FakeSock()
        clock.now = 9.0
        guard.opened(newest)
        self.assertEqual(guard.trim(5, keep=newest), 1)     # six connections, cap five
        self.assertEqual([s.shut for s in socks], [0, 1, 0, 0, 0], "the oldest IDLE one goes, the busy older one stays")
        self.assertEqual(newest.shut, 0)
        self.assertEqual(guard.trim(5, keep=newest), 0, "a connection already being closed is not counted again")
        guard.trim(1, keep=newest)
        self.assertEqual(socks[0].shut, 0, "never a busy one, whatever the cap")
        self.assertEqual(newest.shut, 0, "never the connection just accepted")

    def test_idle_connections_are_closed_by_age(self):
        clock = Clock(0.0)
        guard = self.m.ConnectionGuard(clock=clock)
        old, young = FakeSock(), FakeSock()
        guard.opened(old)
        clock.now = 8.0
        guard.opened(young)
        clock.now = 12.0
        self.assertEqual(guard.close_idle(10.0), 1)
        self.assertEqual((old.shut, young.shut), (1, 0))
        guard.set_busy(young, True)
        clock.now = 99.0
        self.assertEqual(guard.close_idle(10.0), 0, "busy: not closed however long it has been open")
        guard.set_busy(young, False)
        clock.now = 120.0
        self.assertEqual(guard.close_idle(10.0), 1, "idle again, and idle since the request ended")

    def _hold_server(self, cap):
        outer = self

        class Hold(self.m.TrackedHandlerMixin, BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            timeout = 30

            def log_message(self, *a):
                pass

            def do_GET(self):
                if self.path == "/hold":
                    self.server.entered.set()
                    self.server.release.wait(15)
                data = b"ok"
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        class Held(self.m.GuardedServerMixin, ThreadingHTTPServer):
            daemon_threads = True
            allow_reuse_address = True

        server = Held(("127.0.0.1", 0), Hold)
        server.max_connections = cap
        server.entered, server.release = threading.Event(), threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(lambda: (server.release.set(), server.shutdown(), server.server_close()))
        return server

    def test_a_real_server_over_its_cap_closes_old_idle_connections_but_not_the_one_at_work(self):
        server = self._hold_server(cap=3)
        port = server.server_address[1]
        working = socket.create_connection(("127.0.0.1", port), timeout=10)
        working.sendall(b"GET /hold HTTP/1.1\r\nHost: x\r\n\r\n")
        self.assertTrue(server.entered.wait(5), "the request is being handled")
        idle = []
        for _ in range(4):
            idle.append(socket.create_connection(("127.0.0.1", port), timeout=10))
            time.sleep(0.2)
        # five connections, cap three: the two OLDEST idle ones were closed (they read end-of-file), the busy one and the newest stay
        for gone in idle[:2]:
            gone.settimeout(5)
            self.assertEqual(gone.recv(10), b"")
        for kept in idle[2:]:
            kept.settimeout(0.3)
            with self.assertRaises(socket.timeout):
                kept.recv(10)
        server.release.set()
        working.settimeout(5)
        answer = b""
        while b"ok" not in answer:
            chunk = working.recv(200)
            self.assertTrue(chunk, "the busy connection was cut: %r" % answer)
            answer += chunk
        self.assertIn(b"200 OK", answer)
        for sock in idle + [working]:
            sock.close()

    def test_out_of_files_every_idle_connection_gives_way(self):
        server = self._hold_server(cap=100)
        idle, busy = FakeSock(), FakeSock()
        server.guard.opened(idle)
        server.guard.opened(busy)
        server.guard.set_busy(busy, True)
        with mock.patch("socketserver.TCPServer.get_request", side_effect=OSError(errno.EMFILE, "Too many open files")):
            with self.assertRaises(OSError):
                server.get_request()
        self.assertEqual((idle.shut, busy.shut), (1, 0))
        other = FakeSock()
        server.guard.opened(other)
        with mock.patch("socketserver.TCPServer.get_request", side_effect=OSError(errno.ECONNABORTED, "aborted")):
            with self.assertRaises(OSError):
                server.get_request()
        self.assertEqual(other.shut, 0, "only running out of files closes idle connections")

    def test_the_helpers_server_and_handler_use_the_guard(self):
        self.assertTrue(issubclass(self.m.Server, self.m.GuardedServerMixin))
        self.assertTrue(issubclass(self.m.Handler, self.m.TrackedHandlerMixin))
        self.assertEqual(self.m.MAX_CONNECTIONS, 200)

    def test_the_launchd_plist_of_a_new_install_allows_4096_files(self):
        with open(os.path.join(os.path.dirname(self.m.__file__), "install.sh"), encoding="utf-8") as f:
            text = f.read()
        start = text.index('cat > "$PLIST" <<EOF\n') + len('cat > "$PLIST" <<EOF\n')
        body = re.sub(r"\$\{?[A-Za-z_]+\}?", "x", text[start:text.index("\nEOF\n", start)])
        plist = plistlib.loads(body.encode("utf-8"))
        self.assertIs(plist["KeepAlive"], True)
        self.assertEqual(plist["SoftResourceLimits"], {"NumberOfFiles": 4096})
        self.assertEqual(plist["HardResourceLimits"], {"NumberOfFiles": 4096})

    # ---- 2. idle timeout, and nothing that works is cut
    def _serve(self, handler):
        server = self.m.Server(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(lambda: (server.shutdown(), server.server_close()))
        return server

    def test_an_idle_connection_is_closed_after_the_timeout(self):
        with mock.patch.object(self.m.Handler, "timeout", 0.4):
            server = self._serve(self.m.Handler)
            quiet = socket.create_connection(server.server_address, timeout=5)
            started = time.time()
            self.assertEqual(quiet.recv(10), b"")
            self.assertLess(time.time() - started, 3.0)
            quiet.close()
        self.assertEqual(self.m.Handler.timeout, 60.0)

    def test_a_request_that_takes_longer_than_the_timeout_is_not_cut(self):
        class Slow(self.m.Handler):
            timeout = 0.4

            def do_GET(self):
                time.sleep(1.2)                 # the work is longer than the idle timeout: only a wait on the socket may be cut
                self._json({"slow": True})
        server = self._serve(Slow)
        conn = http.client.HTTPConnection("127.0.0.1", server.server_address[1], timeout=10)
        conn.request("GET", "/anything")
        response = conn.getresponse()
        self.assertEqual((response.status, json.loads(response.read())), (200, {"slow": True}))
        conn.close()

    # ---- 4. the watchdog
    def _watchdog(self, counts, limit=100, clock=None, sockets=()):
        clock = clock or Clock()
        guard = self.m.ConnectionGuard(clock=clock)
        for sock in sockets:
            guard.opened(sock)
        server = FakeServer(guard)
        res = self.resources(server, clock)
        seen = list(counts)
        watchdog = self.m.Watchdog(res, count_files=lambda: seen.pop(0) if len(seen) > 1 else seen[0], limit=lambda: limit,
                                   every=0.01, settle=0, sleep=lambda s: None)
        return watchdog, res, server, guard

    def test_below_sixty_percent_nothing_happens(self):
        old = FakeSock()
        clock = Clock(0.0)
        watchdog, res, server, guard = self._watchdog([60], clock=clock, sockets=[old])
        guard.clock = lambda: 100.0
        self.assertEqual(watchdog.tick(), "ok")
        self.assertEqual(old.shut, 0)
        self.assertFalse(server.down.wait(0.2))

    def test_above_sixty_percent_the_idle_ones_older_than_ten_seconds_are_closed(self):
        clock = Clock(0.0)
        old, young, busy = FakeSock(), FakeSock(), FakeSock()
        watchdog, res, server, guard = self._watchdog([70, 50], clock=clock, sockets=[old, busy])
        mono = Clock(0.0)
        guard.clock = mono
        guard.opened(young)
        guard.items[old][1] = guard.items[busy][1] = -30.0         # both have been quiet for 30 s
        guard.set_busy(busy, True)
        guard.items[busy][1] = -30.0
        self.assertEqual(watchdog.tick(), "cleaned")
        self.assertEqual((old.shut, young.shut, busy.shut), (1, 0, 0), "old idle closed; a young one and a busy one are not")
        self.assertFalse(server.down.wait(0.2), "back under 85 %: no restart")

    def test_still_above_eighty_five_percent_after_cleaning_it_restarts_and_writes_why(self):
        watchdog, res, server, guard = self._watchdog([90, 90, 90])
        self.assertEqual(watchdog.tick(), "restart")
        self.assertTrue(server.down.wait(3), "serve_forever is stopped, so the process exits 0 and launchd starts it again")
        with open(os.path.join(self.tmp.name, self.m.RESTART_STATE_NAME)) as f:
            state = json.load(f)
        self.assertEqual(state["last"]["reason"], "open files 90/100")
        self.assertEqual(oct(os.stat(self.state.replace("config.json", self.m.RESTART_STATE_NAME)).st_mode & 0o777), "0o600")
        self.assertEqual([n for n in os.listdir(self.tmp.name) if n.endswith(".tmp")], [], "written atomically: no temporary file left")
        self.assertEqual(watchdog.tick(), "stopping")
        # the NEXT run reads the reason back and says it in its health
        again = self.m.Resources()
        again.configure(self.state)
        health = again.health(count_files=lambda: 5, limit=lambda: 100)
        self.assertEqual(health["resources"]["last_restart"]["reason"], "open files 90/100")
        self.assertEqual(health["resources"]["restarts_24h"], 1)
        self.assertRegex(health["resources"]["last_restart"]["at"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")

    def test_no_more_than_three_self_restarts_an_hour(self):
        clock = Clock()
        watchdog, res, server, guard = self._watchdog([95], clock=clock)
        res.recent = [{"at": clock.now - 600 * (i + 1), "reason": "open files 90/100", "auto": True} for i in range(3)]
        self.assertEqual(watchdog.tick(), "held")
        self.assertFalse(server.down.wait(0.3), "the helper stays up")
        health = res.health(count_files=lambda: 95, limit=lambda: 100)
        self.assertIs(health["resources"].get("restart_held"), True, "and says so in its health")
        clock.now += 3000                                     # the oldest restart is now more than an hour back
        self.assertEqual(watchdog.tick(), "restart")
        self.assertTrue(server.down.wait(3))

    def test_a_manual_restart_does_not_use_up_the_watchdogs_hour(self):
        clock = Clock()
        res = self.resources(FakeServer(), clock)
        res.recent = [{"at": clock.now - 60, "reason": "restart requested", "auto": False}] * 5
        self.assertTrue(res.auto_allowed())

    def test_a_damaged_state_file_is_ignored(self):
        path = os.path.join(self.tmp.name, self.m.RESTART_STATE_NAME)
        for text in ("not json", "[]", '{"last": {"at": "yesterday"}, "recent": "x"}', '{"last": {"at": true, "reason": 5}}'):
            with open(path, "w") as f:
                f.write(text)
            res = self.m.Resources()
            res.configure(self.state)
            self.assertIsNone(res.last, text)
            self.assertIsNone(res.health(count_files=lambda: 1, limit=lambda: 2)["resources"]["last_restart"])

    def test_a_reason_read_back_is_plain_words_only(self):
        path = os.path.join(self.tmp.name, self.m.RESTART_STATE_NAME)
        with open(path, "w") as f:
            json.dump({"last": {"at": 1.8e9, "reason": "open files 218/256\n\x1b[31m" + "x" * 500}, "recent": []}, f)
        res = self.m.Resources()
        res.configure(self.state)
        reason = res.health(count_files=lambda: 1, limit=lambda: 2)["resources"]["last_restart"]["reason"]
        self.assertTrue(reason.startswith("open files 218/256"))
        self.assertTrue(all(" " <= ch <= "~" for ch in reason) and len(reason) <= 120)

    # ---- 5. health
    def test_the_health_part_is_counts_and_words(self):
        res = self.resources(FakeServer(self.m.ConnectionGuard()))
        health = res.health(count_files=lambda: 40, limit=lambda: 4096)
        self.assertEqual(health["restart"], 1)
        self.assertEqual(set(health["resources"]), {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart"})
        self.assertEqual((health["resources"]["open_files"], health["resources"]["file_limit"], health["resources"]["last_restart"]),
                         (40, 4096, None))
        for key, value in health["resources"].items():
            self.assertTrue(value is None or isinstance(value, int), (key, value))

    # ---- 6. the restart itself
    def test_a_manual_restart_answers_busy_then_accepts_then_is_rate_limited(self):
        clock = Clock()
        server = FakeServer()
        res = self.resources(server, clock)
        code, answer, _ = res.manual_restart("A take is being recorded.")
        self.assertEqual((code, answer["error"], answer["message"]), (409, "busy", "A take is being recorded."))
        self.assertFalse(server.down.wait(0.2), "busy: nothing was cut")
        self.assertFalse(os.path.exists(os.path.join(self.tmp.name, self.m.RESTART_STATE_NAME)), "a refused restart writes nothing")
        started = time.time()
        code, answer, _ = res.manual_restart(None)
        self.assertEqual((code, answer), (202, {"restarting": True}))
        self.assertTrue(server.down.wait(3))
        self.assertGreaterEqual(time.time() - started, 0.4, "about half a second after the answer")
        code, answer, headers = res.manual_restart(None)
        self.assertEqual(code, 429)
        self.assertIn("Retry-After", headers)
        clock.now += 31
        self.assertEqual(res.manual_restart(None)[0], 202)
        self.assertEqual(res.restarts_24h(), 0, "a restart somebody asked for is not 'by itself'")

    def test_the_rate_limit_survives_the_restart_itself(self):
        clock = Clock()
        self.assertEqual(self.resources(FakeServer(), clock).manual_restart(None)[0], 202)
        next_run = self.resources(FakeServer(), clock)                    # the process that started afterwards read the state file
        self.assertEqual(next_run.manual_restart(None)[0], 429)


# ---------------------------------------------------------------- the soak test
DRIVER = r'''
import json, os, resource, sys, threading
resource.setrlimit(resource.RLIMIT_NOFILE, (64, 64))        # the rig's helper had 256; this one has 64 so the test is quick
sys.dont_write_bytecode = True
helper_dir, module, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
sys.path.insert(0, helper_dir)
m = __import__(module)
%(setup)s
change = m.raise_file_limit() if hasattr(m, "raise_file_limit") else None
server = m.Server(("127.0.0.1", port), m.Handler)
if hasattr(m, "start_resources"):
    m.WATCHDOG_EVERY_S, m.CLEAN_MIN_AGE_S = 0.3, 0.5
    m.start_resources(server, os.path.join(sys.argv[4], "config.json"))
print("READY", json.dumps(change), flush=True)
try:
    server.serve_forever()
finally:
    if hasattr(server, "drain"):
        server.drain(1)
    server.server_close()
'''


class SoakTests(unittest.TestCase):
    """300 idle clients against the real server of a helper that may open 64 files: it must keep answering and never run out.
    Subclass: HELPER_DIR, MODULE, SETUP (python lines that make the module answer `probe` from loopback), PROBE (a path that answers 200).
    SOAK_HELPER_DIR points the test at another copy of the helper folder (to show that the old code fails)."""
    HELPER_DIR = MODULE = SETUP = PROBE = None
    CLIENTS = 300

    def free_port(self):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        return port

    def ask(self, port, timeout):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
        try:
            conn.request("GET", self.PROBE)
            response = conn.getresponse()
            response.read()
            return response.status
        finally:
            conn.close()

    def test_300_idle_clients_cannot_stall_a_helper_with_64_files(self):
        if sys.platform == "win32":
            self.skipTest("no resource module")
        helper_dir = os.environ.get("SOAK_HELPER_DIR") or self.HELPER_DIR
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        port = self.free_port()
        proc = subprocess.Popen([sys.executable, "-c", DRIVER % {"setup": self.SETUP}, helper_dir, self.MODULE, str(port), tmp.name],
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, universal_newlines=True)
        self.addCleanup(lambda: (proc.kill(), proc.wait(), proc.stdout.close(), proc.stderr.close()))
        self.assertTrue(proc.stdout.readline().startswith("READY"), "the helper did not start")
        self.assertEqual(self.ask(port, 5), 200)
        clients, refused = [], 0
        burst_ends = time.time() + 6          # the burst of a client that went away without closing is quick; do not wait on a stalled helper
        for _ in range(self.CLIENTS):
            if time.time() > burst_ends:
                break
            try:
                clients.append(socket.create_connection(("127.0.0.1", port), timeout=0.3))
            except OSError:
                refused += 1
        peak = 0
        answered = False
        end = time.time() + 12
        while time.time() < end and not answered:
            try:
                answered = self.ask(port, 3) == 200
            except OSError:
                answered = False
            if os.path.isdir("/proc/%d/fd" % proc.pid):
                peak = max(peak, len(os.listdir("/proc/%d/fd" % proc.pid)))
            time.sleep(0.2)
        for sock in clients:
            sock.close()
        proc.kill()
        proc.wait()
        err = proc.stderr.read()
        print("\nsoak %s: %d clients connected, %d refused, answered after the burst: %s, files in use at most %d of 64"
              % (self.MODULE, len(clients), refused, answered, peak))
        self.assertTrue(answered, "the helper stopped answering with %d idle clients" % len(clients))
        self.assertNotIn("Too many open files", err, "a client was handed 'Too many open files'")
        if peak:
            self.assertLessEqual(peak, 64)
