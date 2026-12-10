"""The Library Link's Remote Connections switch, helper 0.5.3: the native walk through Playback's window (fast), the timing it reports,
the timeout that names its step, and the permission reading that follows a grant without a restart.
Everything macOS and Playback do is a fake here (a fake accessibility tree with a cost for every call, a fake child process, a fake clock);
the real calls need the tracks Mac.

Run:  python3 -m unittest discover -s scripts/playback-helper-tests -v   (Python 3.9 or newer)"""
import contextlib
import io
import os
import subprocess
import sys
import unittest
from unittest import mock

sys.dont_write_bytecode = True      # never leave a __pycache__ inside the helper folder: it is a bundle of plain files
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper"))
import playback_library as pl  # noqa: E402

T0 = 1_800_000_000.0
NAMES = ["Settings", "Menu", "Main Menu", "Hamburger", "Open Menu"]
CLOSE = ["Close", "Close Menu", "Dismiss"]


class FakeAX:
    """A Playback window of ~400 elements that behaves like the real one: the menu button opens a panel with `Playback Remote`
    (a static text that refuses AXPress, so it is clicked), the row opens the `Allow Remote Connections` checkbox, the checkbox opens
    the port. Every call costs `cost` seconds of the fake clock (System Events: 0.035; the accessibility API itself: ~0.001)."""

    def __init__(self, cost=0.001, filler=400, edit_mode=False, dialog=False, menu_label="Settings", box_on=False, row_role="AXButton"):
        self.now, self.cost, self.calls, self.walks = 0.0, cost, 0, 0
        self.menu_open = self.row_open = False
        self.box_on, self.port = box_on, box_on
        self.edit_mode, self.dialog, self.menu_label, self.row_role = edit_mode, dialog, menu_label, row_role
        self.presses, self.clicks = [], []
        self.other_screen = False                                  # a sub screen such as "Waveform Size": a Back button and nothing else
        self.filler = [("filler%d" % n, "AXGroup" if n % 5 == 0 else "AXStaticText" if n % 2 else "AXButton",
                        ["item %d" % n]) for n in range(filler)]

    def spend(self):
        self.calls += 1
        self.now += self.cost

    def sleep(self, seconds):
        self.now += seconds

    def clock(self):
        return self.now

    # the tree
    def windows(self):
        self.spend()
        self.walks += 1
        return ["window"]

    def _tree(self):
        tree = {"window": [n for n, _r, _l in self.filler] + ["menu_button"] + (["done"] if self.edit_mode else [])
                + (["sheet"] if self.dialog else []) + (["panel"] if self.menu_open else []),
                "panel": ["back"] if self.other_screen else ["back", "box"] if self.row_open else ["row"]}
        return tree

    def children(self, element):
        self.spend()
        return self._tree().get(element, [])

    def _node(self, element):
        fixed = {"window": ("AXWindow", []), "menu_button": ("AXButton", [self.menu_label]), "done": ("AXButton", ["DONE"]),
                 "sheet": ("AXSheet", []), "panel": ("AXGroup", []), "row": (self.row_role, ["Playback Remote"]),
                 "back": ("AXButton", ["Back"]), "box": ("AXCheckBox", ["Allow Remote Connections"])}
        if element in fixed:
            return fixed[element]
        for name, role, labels in self.filler:
            if name == element:
                return role, labels
        return "AXUnknown", []

    def role(self, element):
        self.spend()
        return self._node(element)[0]

    def subrole(self, element):
        self.spend()
        return "AXStandardWindow"

    def labels(self, element):
        self.spend()
        return list(self._node(element)[1])

    def value(self, element):
        self.spend()
        return ("1" if self.box_on else "0") if element == "box" else None

    def frame(self, element):
        self.spend()
        return {"window": (0.0, 0.0, 1512.0, 982.0), "menu_button": (1440.0, 60.0, 40.0, 40.0)}.get(element, (100.0, 500.0, 40.0, 40.0))

    def press(self, element):
        self.spend()
        if element == "row" and self.row_role == "AXStaticText":
            return False                                           # a static text refuses AXPress
        self.presses.append(element)
        self._act(element)
        return True

    def click(self, element):
        self.spend()
        self.clicks.append(element)
        self._act(element)
        return True

    def click_point(self, x, y):
        self.spend()
        self.clicks.append("point")                                # the bare X that closes the settings list
        self.menu_open = self.row_open = False
        self.points = getattr(self, "points", []) + [(round(x), round(y))]
        return True

    def _act(self, element):
        if element == "menu_button":
            self.menu_open = not self.menu_open                    # the settings button toggles the list
            self.row_open = self.row_open and self.menu_open
        elif element == "row":
            self.row_open = True
        elif element == "box":
            self.box_on = not self.box_on
            self.port = self.box_on
        elif element == "back":
            self.row_open = self.other_screen = False                                  # Back leaves the Playback Remote screen for the settings list

    def switcher(self, **kw):
        return pl.AXSwitcher(self, lambda: self.port, clock=self.clock, sleep=self.sleep, emit=self.lines.append if hasattr(self, "lines") else None,
                             hamburger_names=NAMES, close_names=CLOSE, recipe={"screen": [1512, 982], "close": [1248, 83]}, **kw)


def applescript_shaped(api, passes=5):
    """What the System Events script did: every search rebuilt the element list and asked every element for its role and, for a
    button, up to four more attributes; about five searches per attempt."""
    for _ in range(passes):
        for window in api.windows():
            stack = [window]
            while stack:
                for child in api.children(stack.pop()):
                    api.role(child)
                    for _label in range(4):
                        api.labels(child)
                    stack.append(child)
    return api.now


class NativeWalkTests(unittest.TestCase):
    def test_the_native_walk_switches_on_a_400_element_window_inside_the_budget(self):
        api = FakeAX(cost=0.001)
        api.lines = []
        run = api.switcher()
        reply = run.run("switch")
        self.assertEqual(reply, "switched|closed")
        self.assertLess(api.now, 10.0)                                   # the budget; the hard stop stays 35 s
        self.assertTrue(api.port)
        self.assertEqual((api.menu_open, api.row_open), (False, False))     # the menu is left closed
        self.assertEqual(api.presses, ["menu_button", "row", "box", "back"])   # open, row, switch, Back
        self.assertEqual(api.clicks, ["point"])                          # AXPress works on the row button; the one click is the close X
        self.assertEqual([name for name, _s in run.steps], ["find_menu", "open_row", "press_box", "port", "close"])
        self.assertLessEqual(api.walks, 6)                               # one walk per step (the close step walks after each press)

    def test_the_system_events_shape_cannot_finish_the_same_window_inside_the_hard_stop(self):
        api = FakeAX(cost=0.035)                                         # measured: ~35 ms for every System Events query
        self.assertGreater(applescript_shaped(api), 35.0)

    def test_the_native_walk_with_the_system_events_price_per_call_is_not_the_point_but_one_walk_is_all_it_reads(self):
        api = FakeAX(cost=0.001)
        run = api.switcher()
        run.walk()
        run.walk()                                                       # cached: no second pass until something is pressed
        self.assertEqual(api.walks, 1)
        elements = 400 + 1                                               # the filler and the menu button
        self.assertEqual(api.calls, 1 + 1 + (1 + elements) + elements)   # windows, its subrole, children of every node, role of every element

    def test_names_are_read_only_for_the_wanted_role(self):
        api = FakeAX()
        run = api.switcher()
        walk = run.walk()
        before = api.calls
        run.find(walk, "AXCheckBox", ["Allow Remote Connections"])
        self.assertEqual(api.calls, before)                              # no checkbox in the closed window: nothing was asked
        run.find(walk, "AXButton", ["DONE"])
        buttons = sum(1 for _e, role in walk.elements if role == "AXButton")
        self.assertEqual(api.calls - before, buttons)                    # one name read per button, once

    def test_the_guards_are_the_same(self):
        for kwargs, code in (({"edit_mode": True}, "edit_mode"), ({"dialog": True}, "dialog_open"), ({"box_on": True}, "already_on")):
            api = FakeAX(**kwargs)
            self.assertTrue(api.switcher().run("switch").startswith(code + "|"), code)
            self.assertEqual(api.presses, [], code)                      # nothing was pressed

    def test_a_menu_button_with_another_name_is_found_in_the_top_right_corner(self):
        api = FakeAX(menu_label="")
        self.assertEqual(api.switcher().run("switch"), "switched|closed")
        self.assertEqual(api.presses[0], "menu_button")

    def test_the_row_is_a_button_on_playback_8_5_4_and_static_text_on_older_builds(self):
        for role in ("AXButton", "AXStaticText"):
            api = FakeAX(row_role=role)
            self.assertEqual(api.switcher().run("switch"), "switched|closed", role)
            self.assertEqual((api.menu_open, api.row_open), (False, False), role)      # Back, then the settings button: left closed

    def test_it_starts_from_whatever_screen_of_the_menu_a_person_left_open(self):
        # the rig left Playback on the Playback Remote screen (box visible) and then on another sub screen (Back, no row, no box)
        api = FakeAX()
        api.menu_open = api.row_open = True
        self.assertEqual(api.switcher().run("switch"), "switched|closed")
        self.assertEqual((api.menu_open, api.row_open), (False, False))
        api = FakeAX()
        api.menu_open, api.other_screen = True, True
        self.assertEqual(api.switcher().run("switch"), "switched|closed")
        self.assertEqual((api.menu_open, api.row_open, api.other_screen), (False, False, False))

    def test_a_menu_left_open_on_a_sub_screen_is_closed_again(self):
        api = FakeAX()
        api.menu_open = api.row_open = True
        self.assertEqual(api.switcher().run("close"), "close|closed")
        self.assertEqual((api.menu_open, api.row_open), (False, False))

    def test_playbacks_own_menu_button_is_called_settings(self):
        # On Playback 8.5.4 the top-right button that opens the menu holding "Playback Remote" is labelled "Settings"
        # (the rig, 2026-12-09); refusing it left the helper pressing the setlist menu button instead.
        api = FakeAX(menu_label="Settings")
        self.assertEqual(api.switcher().run("switch"), "switched|closed")
        self.assertEqual(api.presses[0], "menu_button")

    def test_the_corner_guess_never_presses_sync_or_log_out(self):
        for label in ("Playback Sync", "Log Out"):
            api = FakeAX(menu_label=label)
            self.assertEqual(api.switcher().run("switch"), "no_hamburger|closed", label)
            self.assertEqual(api.presses, [], label)

    def test_a_window_that_answers_too_slowly_stops_at_the_budget_and_names_the_step(self):
        api = FakeAX(cost=0.5)                                           # 400 elements x 2 calls x 0.5 s: the first walk alone is 400 s
        reply = api.switcher(budget=21.0).run("switch")
        self.assertTrue(reply.startswith("timeout|find_menu|"), reply)
        self.assertLess(api.now, 21.0 + 3.0 + 2.0)                       # it stopped itself near its budget, not at the hard stop

    def test_without_the_permission_the_first_call_says_so(self):
        api = FakeAX()

        def refuse():
            raise pl.AXError(-25211, "accessibility is not allowed for this process")
        api.windows = refuse
        self.assertTrue(api.switcher().run("switch").startswith("error|-25211|"))

    def test_close_mode_only_closes(self):
        api = FakeAX()
        api.menu_open = True                                       # the settings list is open
        self.assertEqual(api.switcher().run("close"), "close|closed")
        self.assertEqual((api.presses, api.clicks, api.points), ([], ["point"], [(1248, 83)]))   # the X, scaled to the window

    def test_the_steps_are_written_as_they_happen_so_a_killed_run_says_where_it_was(self):
        api = FakeAX()
        api.lines = []
        api.switcher().run("switch")
        self.assertEqual(api.lines[0], "running find_menu")
        steps, running = pl.progress_steps("\n".join(api.lines))
        self.assertEqual((len(steps), running), (5, None))
        self.assertEqual(pl.progress_steps("running find_menu\nstep find_menu 0.20\nrunning open_row\n"), ([("find_menu", 0.2)], "open_row"))
        self.assertEqual(pl.progress_steps(b"running port\n"), ([], "port"))
        self.assertEqual(pl.progress_steps(None), ([], None))


class Clock:
    def __init__(self):
        self.t = T0

    def __call__(self):
        return self.t


class SwitchBase(unittest.TestCase):
    def setUp(self):
        self._cfg, self._permission = dict(pl.CFG), pl.PERMISSION
        pl.CFG.clear()
        pl.CFG.update(pl.DEFAULTS)
        self.clock = Clock()

        class Trust:
            def trusted(self_):
                return True
        pl.PERMISSION = pl.Permission(clock=self.clock, api=Trust())
        self.sw = pl.RemoteSwitch(clock=self.clock)
        self.sw.listening = lambda: False
        self.sw.playback_running = lambda: True
        self.sw.idle_seconds = lambda: 60.0
        self.addCleanup(self.restore)

    def restore(self):
        pl.PERMISSION = self._permission
        pl.CFG.clear()
        pl.CFG.update(self._cfg)

    def reply(self, text, seconds=0.0):
        def run(mode, timeout):
            self.clock.t += seconds
            return subprocess.CompletedProcess([], 0, stdout=text, stderr="")
        self.sw.run_script = run


class TimingAndTimeoutTests(SwitchBase):
    STEPS = "running find_menu\nstep find_menu 0.21\nrunning open_row\nstep open_row 0.42\nrunning press_box\nstep press_box 0.11\n"

    def test_one_info_line_with_the_time_of_each_step_and_the_total_in_health(self):
        self.reply(self.STEPS + "running port\nstep port 0.80\nrunning close\nstep close 0.30\nswitched|closed", seconds=2.0)
        seen = []
        self.sw.listening = lambda: (seen.append(1), len(seen) > 1)[1]       # off when looked at first, on after the run
        with self.assertLogs(pl.log, level="INFO") as caught:
            self.sw._ensure()
        lines = [r.getMessage() for r in caught.records]
        self.assertIn("remote switch steps: find_menu 0.2 s, open_row 0.4 s, press_box 0.1 s, port 0.8 s, close 0.3 s", lines)
        self.assertEqual(self.sw.status()["last_attempt_seconds"], 2.0)

    def test_last_attempt_seconds_is_null_before_any_attempt(self):
        self.assertIsNone(self.sw.status()["last_attempt_seconds"])

    def test_a_run_that_stopped_itself_names_its_step(self):
        self.reply(self.STEPS + "running port\ntimeout|port|closed")
        with self.assertLogs(pl.log, level="WARNING") as caught:
            self.assertEqual(self.sw._ensure(), "failed")
        self.assertIn("ran out of time in step port", " ".join(r.getMessage() for r in caught.records))
        status = self.sw.status()
        self.assertEqual((status["state"], self.sw.message_key, self.sw.failures), ("failed", "timeout", 1))
        self.assertIn("Playback's window answered too slowly (step: port)", status["message"])

    def test_a_run_killed_at_the_hard_stop_names_the_step_it_was_in(self):
        def killed(mode, timeout):
            if mode == "close":
                return subprocess.CompletedProcess([], 0, stdout="close|closed", stderr="")
            raise subprocess.TimeoutExpired("python3", 25, output=b"running find_menu\nstep find_menu 0.2\nrunning open_row\n")
        self.sw.run_script = killed
        with self.assertLogs(pl.log, level="INFO") as caught:
            self.assertEqual(self.sw._ensure(), "failed")
        text = " ".join(r.getMessage() for r in caught.records)
        self.assertIn("remote switch steps: find_menu 0.2 s", text)
        self.assertIn("ran out of time in step open_row", text)
        self.assertIn("(step: open_row)", self.sw.status()["message"])

    def test_a_timeout_without_a_known_step_still_says_it_in_plain_words(self):
        def killed(mode, timeout):
            raise subprocess.TimeoutExpired("osascript", 25)
        self.sw.run_script = killed
        self.sw._ensure()
        self.assertEqual(self.sw.status()["message"], "Playback's window answered too slowly (step: unknown).")

    def test_the_stop_that_follows_three_timeouts_is_added_to_the_sentence(self):
        self.reply("timeout|open_row|closed")
        for n in range(3):
            self.clock.t = T0 + n * 130
            self.sw._ensure()
        self.assertEqual(self.sw.status()["message"],
                         "Playback's window answered too slowly (step: open_row). It stops trying for 30 minutes.")

    def test_a_run_that_cannot_close_the_menu_is_asked_to_once_more(self):
        calls = []

        def run(mode, timeout):
            calls.append(mode)
            return subprocess.CompletedProcess([], 0, stdout="timeout|open_row|open" if mode == "switch" else "close|closed", stderr="")
        self.sw.run_script = run
        self.sw._ensure()
        self.assertEqual(calls, ["switch", "close"])

    def test_a_native_error_without_the_permission_is_needs_permission(self):
        self.reply("error|-25211|accessibility is not allowed for this process|closed")
        self.assertEqual(self.sw._ensure(), "needs_permission")
        self.assertEqual(self.sw.failures, 0)


class FallbackTests(SwitchBase):
    def setUp(self):
        super().setUp()
        self.ran = []
        self.sw.run_native = lambda mode, timeout: (self.ran.append("native"), subprocess.CompletedProcess([], 0, stdout="ax_unavailable|not macOS\n", stderr=""))[1]
        self.sw.run_applescript = lambda mode, timeout: (self.ran.append("applescript"), subprocess.CompletedProcess([], 0, stdout="switched|closed\n", stderr=""))[1]

    def test_the_system_events_script_runs_only_where_the_native_calls_cannot_load(self):
        self.sw.run_script("switch", 25)
        self.sw.run_script("switch", 25)
        self.assertEqual(self.ran, ["native", "applescript", "applescript"])    # asked once, then remembered

    def test_native_answers_are_used_as_they_are(self):
        self.sw.run_native = lambda mode, timeout: (self.ran.append("native"), subprocess.CompletedProcess([], 0, stdout="switched|closed\n", stderr=""))[1]
        self.sw.run_script("switch", 25)
        self.assertEqual(self.ran, ["native"])

    def test_the_setting_can_turn_the_native_walk_off(self):
        pl.CFG["remote_native"] = False
        self.sw.run_script("switch", 25)
        self.assertEqual(self.ran, ["applescript"])

    def test_the_native_run_is_a_child_process_of_this_file(self):
        with mock.patch.object(pl.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout="", stderr="")) as run:
            pl.RemoteSwitch().run_native("close", 10.0)
        args = run.call_args[0][0]
        self.assertEqual(args[3:], ["ax-switch", "close", "6.0"])
        self.assertTrue(args[2].endswith("playback_library.py"))
        self.assertEqual(run.call_args[1]["timeout"], 10.0)

    def test_the_child_command_says_unavailable_where_there_is_no_accessibility_api(self):
        out = io.StringIO()
        with mock.patch.object(pl, "playback_pid", return_value=123), contextlib.redirect_stdout(out):
            self.assertEqual(pl.ax_switch("switch", 20.0), 0)
        if sys.platform != "darwin":
            self.assertTrue(out.getvalue().startswith("ax_unavailable|"), out.getvalue())

    def test_the_native_calls_are_declared_against_the_frameworks_without_a_mac(self):
        api = pl.AXNative(4242, loader=lambda path: mock.MagicMock())       # every attribute the walk uses exists and takes its types
        self.assertEqual(len(api.held), 1)
        api.close()
        self.assertEqual(api.held, [])
        with self.assertRaises(OSError):
            pl.AXNative(4242, loader=lambda path: (_ for _ in ()).throw(OSError("no such framework")))
        if sys.platform != "darwin":
            with self.assertRaises(OSError):
                pl.AXNative(4242)

    def test_the_child_command_says_playback_is_not_running(self):
        out = io.StringIO()
        with mock.patch.object(pl, "playback_pid", return_value=None), contextlib.redirect_stdout(out):
            pl.ax_switch("switch", 20.0)
        self.assertEqual(out.getvalue().strip(), "playback_not_running|closed")


class StaleTrustTests(unittest.TestCase):
    """The helper process ran for days and kept saying `not_granted` after the person had allowed it (an in-process reading of
    AXIsProcessTrusted does not follow a grant). The reading now comes from a short-lived child, and a stale in-process answer is
    never preferred to it."""

    def setUp(self):
        self._cfg, self._permission = dict(pl.CFG), pl.PERMISSION
        pl.CFG.clear()
        pl.CFG.update(pl.DEFAULTS)
        self.addCleanup(self.restore)
        self.clock, self.child, self.spawned, self.args = Clock(), "0", 0, None

        class StaleLib:                      # this process's own answer: never changes after the grant
            def __init__(lib):
                lib.AXIsProcessTrusted = lambda: False
        self.api = pl.AccessibilityAPI(loader=lambda path: StaleLib(), runner=self.runner, clock=self.clock)
        pl.PERMISSION = pl.Permission(clock=self.clock, api=self.api)
        self.sw = pl.RemoteSwitch(clock=self.clock)
        self.sw.listening = lambda: False

    def restore(self):
        pl.PERMISSION = self._permission
        pl.CFG.clear()
        pl.CFG.update(self._cfg)

    def runner(self, args, timeout):
        self.spawned += 1
        self.args = args
        if isinstance(self.child, Exception):
            raise self.child
        return subprocess.CompletedProcess(args, 0, stdout=self.child, stderr="")

    def test_a_grant_shows_in_health_without_a_restart(self):
        self.assertEqual(self.sw.status()["permission"], "not_granted")
        self.assertEqual(self.sw.status()["state"], "off")
        self.assertEqual(self.sw._ensure(), "needs_permission")
        self.child = "1"                                                  # the person switches it on in System Settings
        self.clock.t += 6                                                 # the next status cycle
        status = self.sw.status()
        self.assertEqual((status["permission"], status["state"]), ("granted", "off"))   # in this very process, no restart
        self.assertEqual(pl.PERMISSION.state(), "granted")

    def test_a_revoke_shows_too(self):
        self.child = "1"
        self.assertEqual(pl.PERMISSION.state(), "granted")
        self.child = "0"
        self.clock.t += 6
        self.assertEqual(pl.PERMISSION.state(), "not_granted")

    def test_a_reading_is_reused_for_a_few_seconds_not_one_child_per_look(self):
        for _ in range(10):
            self.sw.status()
        self.assertEqual(self.spawned, 1)
        self.clock.t += 6
        self.sw.status()
        self.assertEqual(self.spawned, 2)

    def test_the_button_reads_afresh(self):
        self.api.trusted()
        self.child = "1"
        with mock.patch.object(pl.Permission, "open_pane", return_value=False):
            code, body = pl.PERMISSION.request()                         # inside the 5 seconds: the ask still reads the child, not the cache
        self.assertEqual((code, body["permission"], body["asked"]), (200, "granted", False))

    def test_the_child_only_reads_and_never_asks(self):
        self.api.trusted()
        self.assertEqual(self.args[1:2], ["-c"])
        self.assertIn("AXIsProcessTrusted", self.args[2])
        self.assertNotIn("WithOptions", self.args[2])                     # the reading shows no window
        self.assertNotIn("prompt", self.args[2].lower())

    def test_no_child_means_the_in_process_reading(self):
        self.child = OSError("cannot start")
        self.assertIs(self.api.trusted(), False)
        self.clock.t += 6
        self.child = "maybe"
        self.assertIs(self.api.trusted(), False)

    def test_nothing_known_is_unknown_not_a_refusal(self):
        self.api.load = lambda path: (_ for _ in ()).throw(OSError("no framework"))
        self.child = OSError("cannot start")
        self.assertIsNone(self.api.trusted())
        self.assertEqual(pl.PERMISSION.state(), "unknown")


if __name__ == "__main__":
    unittest.main()
