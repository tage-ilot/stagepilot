"""The Library Link's Remote Connections switch when macOS has not allowed it (helper 0.5.2): it says `needs_permission` at once, runs
no script, counts no failure and starts no backoff; a run that times out without the permission is `needs_permission`, never `failed`.
The script runner, the port, the clock and macOS's answer about trust are fakes; the AppleScript itself needs a Mac and Playback.

Run:  python3 -m unittest discover -s scripts/playback-helper-tests -v   (Python 3.9 or newer)"""
import os
import subprocess
import sys
import time
import unittest

sys.dont_write_bytecode = True      # never leave a __pycache__ inside the helper folder: it is a bundle of plain files
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper"))
import playback_library as pl  # noqa: E402

LOG_LINE = "remote switch: needs_permission (Accessibility not granted for Playback Library)"
T0 = 1_800_000_000.0


class Clock:
    def __init__(self):
        self.t = T0

    def __call__(self):
        return self.t


class FakeAX:
    """What macOS says about trust: True, False or None (cannot tell). Counts the asks: there must never be one from the switch."""

    def __init__(self, trusted):
        self.value, self.asks = trusted, 0

    def trusted(self):
        return self.value

    def ask(self):
        self.asks += 1
        return self.value


class Base(unittest.TestCase):
    def setUp(self):
        self._cfg, self._permission = dict(pl.CFG), pl.PERMISSION
        pl.CFG.clear()
        pl.CFG.update(pl.DEFAULTS)
        self.clock, self.ax = Clock(), FakeAX(False)
        pl.PERMISSION = pl.Permission(clock=self.clock, api=self.ax)
        self.sw = pl.RemoteSwitch(clock=self.clock)
        self.port_open, self.running, self.idle = False, True, 60.0
        self.sw.listening = lambda: self.port_open
        self.sw.playback_running = lambda: self.running
        self.sw.idle_seconds = lambda: self.idle
        self.runs, self.answers = [], {"switch": "switched|closed", "close": "close|closed"}
        self.sw.run_script = self.fake_script
        self.addCleanup(self.restore)

    def restore(self):
        pl.PERMISSION = self._permission
        pl.CFG.clear()
        pl.CFG.update(self._cfg)

    def fake_script(self, mode, timeout):
        """The fake runner: records the call, then answers what the test planned (an exception is raised, a string is the stdout)."""
        self.runs.append(mode)
        answer = self.answers[mode]
        if isinstance(answer, Exception):
            raise answer
        if mode == "switch" and answer.startswith("switched"):
            self.port_open = True
        return subprocess.CompletedProcess([], 0, stdout=answer + "\n", stderr="")

    def switches(self):
        return self.runs.count("switch")

    def timeout(self):
        self.answers["switch"] = subprocess.TimeoutExpired("osascript", 25)


class NotAllowedTests(Base):
    def test_not_allowed_runs_no_script_and_is_not_a_failure(self):
        self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.assertEqual(self.runs, [])
        self.assertEqual((self.sw.failures, self.sw.blocked_until, self.sw.last_attempt), (0, 0.0, None))
        status = self.sw.status()
        self.assertEqual((status["state"], status["permission"]), ("needs_permission", "not_granted"))
        self.assertIn("Allow", status["message"])

    def test_it_stays_there_and_asks_nothing_however_often_it_is_looked_at(self):
        for later in (0, 3, 31, 125, 601, 1801, 7200):
            self.clock.t = T0 + later
            self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.assertEqual((self.runs, self.sw.failures, self.sw.blocked_until), ([], 0, 0.0))
        self.assertEqual(self.ax.asks, 0)                               # only the installer and the button ask macOS

    def test_it_does_not_wait_for_the_mac_to_be_idle_or_playback_to_run_to_say_so(self):
        self.idle = 0.0
        self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.assertEqual(self.sw.state, "needs_permission")

    def test_asked_is_still_not_allowed(self):
        pl.PERMISSION.last_request = self.clock()                       # the person was just asked: /health says "asked"
        self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.assertEqual((self.runs, self.sw.status()["permission"]), ([], "asked"))

    def test_a_port_that_answers_still_wins(self):
        self.port_open = True
        self.assertEqual(self.sw.ensure_remote_on(), "on")
        self.assertEqual(self.runs, [])

    def test_a_mac_that_cannot_tell_is_not_a_refusal(self):
        self.ax.value = None
        self.assertEqual(self.sw.ensure_remote_on(), "on")
        self.assertEqual(self.runs, ["switch"])

    def test_the_old_marker_path_is_unchanged_when_the_mac_cannot_tell(self):
        self.ax.value = None
        self.sw.run_script = lambda mode, timeout: subprocess.CompletedProcess([], 1, stdout="", stderr="not allowed assistive access (-25211)")
        self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.assertEqual(self.sw.failures, 0)

    def test_a_timeout_without_the_permission_is_needs_permission_not_failed(self):
        self.ax.value = True                                            # allowed when the attempt starts ...
        self.timeout()
        original = self.sw.run_script

        def revoked(mode, timeout):
            self.ax.value = False                                       # ... and gone while the script waits
            return original(mode, timeout)
        self.sw.run_script = revoked
        self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.assertEqual(self.runs, ["switch"])                         # no menu-closing run either: it would wait just the same
        self.assertEqual((self.sw.failures, self.sw.blocked_until), (0, 0.0))
        self.assertEqual(self.sw.status()["state"], "needs_permission")


class AllowedTests(Base):
    """With the permission granted everything is as before."""

    def setUp(self):
        super().setUp()
        self.ax.value = True

    def test_it_switches_on(self):
        self.assertEqual(self.sw.ensure_remote_on(), "on")
        self.assertEqual(self.runs, ["switch"])

    def test_a_timeout_is_still_failed_and_the_menu_is_closed(self):
        self.timeout()
        self.assertEqual(self.sw.ensure_remote_on(), "failed")
        self.assertEqual(self.runs, ["switch", "close"])
        self.assertEqual((self.sw.state, self.sw.message_key, self.sw.failures), ("failed", "timeout", 1))
        self.assertIn("answered too slowly", self.sw.status()["message"])

    def test_three_timeouts_in_a_row_still_back_off(self):
        self.timeout()
        for n in range(3):
            self.clock.t = T0 + n * 130
            self.sw.ensure_remote_on()
        self.assertEqual((self.sw.failures, self.switches()), (3, 3))
        self.assertGreater(self.sw.blocked_until, self.clock.t)

    def test_the_busy_states_are_unchanged(self):
        for code, key in (("edit_mode", "edit_mode"), ("dialog_open", "dialog_open")):
            self.setUp()
            self.ax.value = True
            self.answers["switch"] = code + "|closed"
            self.assertEqual(self.sw.ensure_remote_on(), "user_busy", code)
            self.assertEqual((self.sw.message_key, self.sw.failures), (key, 0))
        self.setUp()
        self.ax.value = True
        self.idle = 1.0
        self.assertEqual(self.sw.ensure_remote_on(), "user_busy")
        self.assertEqual((self.sw.message_key, self.runs), ("idle", []))

    def test_playback_not_running_is_unchanged(self):
        self.running = False
        self.assertEqual(self.sw.ensure_remote_on(), "playback_not_running")
        self.assertEqual(self.runs, [])


class GrantedLaterTests(Base):
    def test_the_next_kick_switches_on_without_waiting_ten_minutes(self):
        self.assertEqual(self.sw.ensure_remote_on(), "needs_permission")
        self.ax.value = True                                            # the person clicked Allow
        self.assertEqual(self.sw.status()["state"], "off")              # /health already says so
        self.clock.t += 5                                               # far inside the 10 minutes the old marker path waits
        self.assertEqual(self.sw.ensure_remote_on(), "on")
        self.assertEqual(self.runs, ["switch"])

    def test_after_the_old_marker_wait_it_is_released_by_the_grant_too(self):
        self.ax.value = None
        self.sw.run_script = lambda mode, timeout: subprocess.CompletedProcess([], 1, stdout="", stderr="not allowed assistive access (-25211)")
        self.sw.ensure_remote_on()
        self.sw.run_script = self.fake_script
        self.ax.value = True
        self.clock.t += 125                                             # past the 2 minutes between attempts, inside the 10 of the wait
        self.assertEqual(self.sw.ensure_remote_on(), "on")

    def test_kick_runs_the_check_in_the_background(self):
        self.sw.ensure_remote_on()
        self.ax.value = True
        self.clock.t += 10
        self.sw.kick()
        for _ in range(100):
            if self.sw.state == "on":
                break
            self.sw.flight.acquire()
            self.sw.flight.release()
            time.sleep(0.02)
        self.assertEqual((self.sw.state, self.runs), ("on", ["switch"]))


class LogTests(Base):
    def lines(self, calls):
        with self.assertLogs(pl.log, level="INFO") as caught:
            pl.log.info("start")
            calls()
        return [r.getMessage() for r in caught.records][1:]

    def test_one_line_when_it_enters_the_state_not_one_per_check(self):
        def many():
            for n in range(6):
                self.clock.t = T0 + n * 31
                self.sw.ensure_remote_on()
        self.assertEqual(self.lines(many), [LOG_LINE])

    def test_one_more_line_each_time_it_comes_back_to_the_state(self):
        def cycle():
            self.sw.ensure_remote_on()
            self.sw.ensure_remote_on()
            self.ax.value = True
            self.clock.t += 5
            self.sw.ensure_remote_on()                                  # on
            self.port_open = False
            self.ax.value = False
            self.clock.t += 500
            self.sw.ensure_remote_on()
        self.assertEqual(self.lines(cycle), [LOG_LINE, "remote switch: switching", "remote switch: on", LOG_LINE])


if __name__ == "__main__":
    unittest.main()
