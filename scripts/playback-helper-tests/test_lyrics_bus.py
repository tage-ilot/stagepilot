"""The Library Link's Lyrics Bus step, helper 0.6.0: `POST /lyrics-bus` sets one song's Lyrics Bus template on Playback's own screen.
Everything macOS and Playback do is a fake here: a fake accessibility tree DRIVEN BY THE FOUR DUMPS of Playback 8.5.4's real screen
(fixtures/ax_main_normal.txt, ax_main_edit.txt, ax_popover.txt, ax_picker.txt, taken on the tracks Mac), a fake child process, fake idle time and
a fake database. The real presses, the one click, the 12 seconds Playback needs to make the cue events and the idle reading need the tracks Mac.

Run:  python3 -m unittest discover -s scripts/playback-helper-tests -v   (Python 3.9 or newer)"""
import hashlib
import http.client
import json
import os
import re
import subprocess
import sys
import threading
import unittest
from unittest import mock

sys.dont_write_bytecode = True      # never leave a __pycache__ inside the helper folder: it is a bundle of plain files
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper"))
import playback_library as pl  # noqa: E402

T0 = 1_800_000_000.0
LINE = re.compile(r"^(?P<role>AX\w+)(?:/(?P<sub>\w+))?(?: title='(?P<title>.*?)')?(?: desc='(?P<desc>.*?)')?(?: value='(?P<value>.*?)')?"
                  r"(?: id=(?P<id>.*?))? en=(?P<en>\d?) @(?P<x>-?\d+),(?P<y>-?\d+) (?P<w>\d+)x(?P<h>\d+)$", re.S)


class Node:
    def __init__(self, role, sub, title, desc, value, ident, en, box):
        self.role, self.sub, self.title, self.desc, self.value, self.ident, self.en, self.box = role, sub, title, desc, value, ident, en, box
        self.kids, self.parent = [], None

    def walk(self):
        yield self
        for kid in self.kids:
            yield from kid.walk()


def load(name):
    """A fixture (the dump of Playback's accessibility tree) as nodes; the application line is dropped, the window is the root."""
    with open(os.path.join(HERE, "fixtures", name + ".txt")) as f:
        raw = f.read().split("\n")
    lines = []
    for line in raw:
        if re.match(r"^\s*AX\w+", line) or not lines:
            lines.append(line)
        else:
            lines[-1] += "\n" + line                   # a description with a line break in it
    stack, root = [], None
    for line in lines[2:]:
        if not line.strip():
            continue
        depth = (len(line) - len(line.lstrip())) // 2
        m = LINE.match(line.strip())
        assert m, line
        node = Node(m["role"], m["sub"] or "", m["title"], m["desc"], m["value"], m["id"] or "", m["en"],
                    (float(m["x"]), float(m["y"]), float(m["w"]), float(m["h"])))
        while len(stack) > depth - 1:
            stack.pop()
        if stack:
            node.parent = stack[-1]
            stack[-1].kids.append(node)
        else:
            root = root or node
        stack.append(node)
    return root


class FakePlayback:
    """Playback's setlist window as a state machine over the fixtures: normal -> (Edit) edit -> (a click on a card) popover -> (the Lyrics Bus row)
    picker -> (a template row) popover with Update -> (Update) edit; Cancel, Back and Edit go back. Every press and click is written to `log`."""

    def __init__(self, titles=("Holy Forever", "Angels", "Crowns Down"), offered=True, pid=648, other_pid=111, frontmost=True, **flags):
        self.titles, self.offered, self.pid, self.other_pid = list(titles), offered, pid, other_pid
        self.is_front = frontmost
        self.screen, self.title, self.log, self.now, self.cost = "normal", None, [], 0.0, 0.001
        self.choice, self.chosen, self.updated, self.clicks = "User Cues", None, False, []
        self.flags = flags                     # covered, no_activate, edit_disabled, dialog, ignore_row, ignore_update, edit_stuck, popover_never, open_stuck, title_late, lost_updates
        self.titled_at = 0.0                   # with title_late: the settings page shows the song's name that long after it opened (as measured)
        self.screen = "edit" if flags.get("start_edit") else "popover" if flags.get("start_popover") else "normal"
        if self.screen == "popover":
            self.title = self.titles[0]
        self.tree = None
        self.rebuild()

    # clock for AXLyricsBus
    def clock(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def spend(self):
        self.now += self.cost

    # the tree
    def rebuild(self):
        name = {"normal": "ax_main_normal", "edit": "ax_main_edit", "popover": "ax_popover", "picker": "ax_picker"}[self.screen]
        self.tree = load(name)
        for node in self.tree.walk():
            if self.screen == "popover":
                if node.role == "AXHeading" and node.parent is not None and node.parent.ident and node.parent.kids and node.parent.kids[0].desc == "Cancel":
                    node.desc = self.title
                    late = node
                if node.ident == pl.LB_LYRICS_BUTTON and node.role == "AXButton":
                    node.desc = "Lyrics Bus, %s" % (self.chosen or self.choice)
                if node.ident == pl.LB_DONE:
                    node.desc, node.en = ("Update", "1") if self.chosen else ("Done", "0")
            if self.screen == "picker" and node.ident == pl.LB_BACK:
                node.desc = self.title
            if self.screen == "edit" and node.ident == pl.LB_EDIT and self.flags.get("edit_disabled"):
                node.en = "0"
            if self.screen == "normal" and node.ident == pl.LB_EDIT and self.flags.get("edit_disabled"):
                node.en = "0"
        if self.screen == "popover" and self.now < self.titled_at:
            late.parent.kids.remove(late)
        if self.screen == "picker" and not self.offered:
            rows = [n for n in self.tree.walk() if n.ident == pl.LB_ROW]
            for n in rows:
                if n.parent is not None and n in n.parent.kids:
                    n.parent.kids.remove(n)
            for n in list(self.tree.walk()):
                if n.ident == "SongMenuSongDetailsLyricCuesTableView":
                    n.kids = [k for k in n.kids if k.ident != pl.LB_ROW]
                    n.kids.append(Node("AXHeading", "", None, "Request Production Cues", None, "", "1", n.box))
                    n.kids.append(Node("AXButton", "", None, "Submit Request", None, "", "1", n.box))

    def windows(self):
        self.spend()
        if self.flags.get("title_late"):
            self.rebuild()
        return [self.tree]

    def children(self, node):
        self.spend()
        kids = list(node.kids)
        if node is self.tree and self.flags.get("dialog") and self.screen in ("normal", "edit"):
            sheet = Node("AXSheet", "", None, None, None, "", "1", (0, 0, 1, 1))
            kids.append(sheet)
        return kids

    def role(self, node):
        self.spend()
        return node.role

    def subrole(self, node):
        self.spend()
        return node.sub

    def identifier(self, node):
        self.spend()
        return node.ident

    def labels(self, node):
        self.spend()
        return [t for t in (node.title, node.desc, node.value) if t]

    def value(self, node):
        self.spend()
        return node.value

    def frame(self, node):
        self.spend()
        return node.box

    def enabled(self, node):
        self.spend()
        return node.en == "1"

    def frontmost(self):
        self.spend()
        return self.is_front

    def activate(self):
        self.spend()
        self.log.append("activate")
        if not self.flags.get("no_activate"):
            self.is_front = True
        return True

    def pid_at(self, x, y):
        self.spend()
        return self.other_pid if self.flags.get("covered") else self.pid

    def perform(self, node, action):
        self.spend()
        self.log.append("%s %s" % (action, node.ident or node.desc))
        return True

    def name(self, node):
        if node.ident == pl.LB_ROW and node.kids:
            return "row " + node.kids[0].desc
        return node.ident if node.ident in (pl.LB_EDIT, pl.LB_LYRICS_BUTTON, pl.LB_DONE, pl.LB_BACK) else (node.desc or node.title or node.role)

    def press(self, node):
        self.spend()
        self.log.append("press %s" % self.name(node))
        if node.role == "AXGroup" and node.ident == pl.LB_ROW:
            return True                                        # as measured: the cell says yes and nothing happens ...
        if node.role == "AXStaticText" and node.ident == pl.LB_ROW:
            return self._row(node.desc)                         # ... its text is what takes the press
        if node.role == "AXStaticText":
            return False                                       # other static text refuses AXPress
        self._act(node)
        return True

    def click(self, node):
        self.spend()
        self.log.append("click %s" % self.name(node))
        self._act(node)
        return True

    def _row(self, template):
        if self.flags.get("ignore_row"):
            return True
        self.chosen = template
        self.screen = "popover"
        self.titled_at = self.now + self.flags.get("title_late", 0.0)
        self.rebuild()
        return True

    def _act(self, node):
        if node.ident == pl.LB_EDIT:
            if self.flags.get("edit_stuck"):
                return
            if self.screen == "normal":
                self.screen = "edit"
            elif self.screen == "edit":
                self.screen = "normal"
        elif node.desc == "Cancel" and self.screen == "popover":
            self.screen, self.chosen = "edit", None
        elif node.ident == pl.LB_LYRICS_BUTTON and self.screen == "popover":
            if self.flags.get("open_stuck"):
                return
            self.screen = "picker"
        elif node.ident == pl.LB_BACK and self.screen == "picker":
            self.screen = "popover"
        elif node.ident == pl.LB_DONE and self.screen == "popover" and node.en == "1":
            if self.flags.get("ignore_update"):
                return
            if self.flags.get("lost_updates", 0) > 0:           # as measured: a press while the page still moves is lost
                self.flags["lost_updates"] -= 1
                return
            self.updated, self.choice, self.screen = True, self.chosen, "edit"
            self.chosen = None
        self.rebuild()

    def click_point(self, x, y):
        self.spend()
        self.log.append("click_point")
        self.clicks.append((x, y))
        if self.screen != "edit" or self.flags.get("popover_never"):
            return True
        cards = [n for n in self.tree.walk() if n.role == "AXStaticText" and n.value in ("Selected", "NotSelected")]
        for index, card in enumerate(sorted(cards, key=lambda n: n.box[0])):
            bx, by, bw, bh = card.box
            if bx <= x <= bx + bw and by <= y <= by + bh:
                self.title = self.titles[index] if index < len(self.titles) else "Another Song"
                self.screen = "popover"
                self.titled_at = self.now + self.flags.get("title_late", 0.0)
                self.rebuild()
        return True

    def bus(self, **kw):
        return pl.AXLyricsBus(self, clock=self.clock, sleep=self.sleep, **kw)

    # what a test reads back
    def presses(self):
        return [line for line in self.log if line.startswith(("press", "click"))]


def restored(test, fake):
    """The screen is as a person left it: no settings window, Edit off."""
    test.assertEqual(fake.screen, "normal", fake.log)


class ScreenTests(unittest.TestCase):
    def test_the_happy_path_in_order(self):
        fake = FakePlayback()
        reply = fake.bus().run("set", "Angels", 2, 1)
        self.assertEqual(reply, "updated|restored")
        self.assertEqual([line for line in fake.log if line != "activate"],
                         ["press TransportEditButton", "click_point", "press SongMenuItemLyricCuesPackSelectionTableViewCell",
                          "press ProPresenter 1 Line Template", "press SongMenuItemDetailsNavigationItemDone", "press TransportEditButton"])
        self.assertEqual(fake.clicks, [(379.5, 224.5)], "one click, at the centre of card 2 (x 258 + 243/2, y 143 + 163/2)")
        self.assertTrue(fake.updated)
        self.assertEqual(fake.choice, "ProPresenter 1 Line Template")
        restored(self, fake)

    def test_the_template_asked_for_is_the_one_chosen(self):
        for lines, name in ((2, "ProPresenter 2 Line Template"), (4, "ProPresenter 4 Line Template")):
            fake = FakePlayback()
            self.assertEqual(fake.bus().run("set", "Holy Forever", 1, lines), "updated|restored")
            self.assertEqual(fake.choice, name)

    def test_playback_is_brought_to_the_front_first_and_a_refusal_to_come_forward_touches_nothing(self):
        fake = FakePlayback(frontmost=False)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "updated|restored")
        self.assertEqual(fake.log[0], "activate")
        fake = FakePlayback(frontmost=False, no_activate=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "not_frontmost|restored")
        self.assertEqual(fake.presses(), [])

    def test_edit_mode_already_on_a_settings_window_or_a_dialog_refuses_and_touches_nothing(self):
        for flags, code in (({"start_edit": True}, "edit_mode"), ({"start_popover": True}, "popover_open"), ({"dialog": True}, "dialog_open"),
                            ({"edit_disabled": True}, "no_edit_button")):
            fake = FakePlayback(**flags)
            screen = fake.screen
            reply = fake.bus().run("set", "Angels", 2, 1)
            self.assertEqual(reply.split("|")[0], code)
            self.assertEqual(fake.presses(), [], code)
            self.assertEqual(fake.screen, screen, "the screen is exactly as it was found")

    def test_edit_mode_that_was_on_is_left_on_and_a_window_that_was_open_is_not_closed(self):
        fake = FakePlayback(start_edit=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "edit_mode|restored")
        self.assertEqual(fake.screen, "edit", "the owner's Edit mode stays")
        fake = FakePlayback(start_popover=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "popover_open|popover_left_open")
        self.assertEqual(fake.screen, "popover", "the owner's window stays: nothing here may press it")
        self.assertEqual(fake.presses(), [])

    def test_a_card_that_is_not_there_is_refused(self):
        fake = FakePlayback()
        self.assertEqual(fake.bus().run("set", "Angels", 9, 1), "no_card|restored")
        self.assertEqual(fake.presses(), [])

    def test_something_over_the_card_means_no_click_and_edit_is_turned_off_again(self):
        fake = FakePlayback(covered=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "covered|restored")
        self.assertEqual(fake.clicks, [])
        self.assertEqual(fake.presses(), ["press TransportEditButton", "press TransportEditButton"])
        restored(self, fake)

    def test_the_wrong_song_in_the_window_is_cancelled_and_nothing_is_changed(self):
        fake = FakePlayback(titles=("Holy Forever", "Somebody Else"))
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "wrong_song|restored")
        self.assertEqual(fake.presses()[-2:], ["press Cancel", "press TransportEditButton"], "the last commands are Cancel, then Edit off")
        self.assertFalse(fake.updated)
        self.assertEqual(fake.choice, "User Cues")
        restored(self, fake)

    def test_the_songs_name_may_come_a_moment_after_the_page(self):
        fake = FakePlayback(title_late=0.9)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "updated|restored")
        self.assertEqual(fake.choice, "ProPresenter 1 Line Template")
        fake = FakePlayback(title_late=60.0)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "wrong_song|restored")
        self.assertFalse(fake.updated)
        fake = FakePlayback(titles=("Holy Forever", "Somebody Else"), title_late=0.9)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "wrong_song|restored")
        self.assertFalse(fake.updated)

    def test_a_title_is_compared_without_case_or_spacing(self):
        fake = FakePlayback(titles=("Holy  Forever",))
        self.assertEqual(fake.bus().run("set", "holy forever", 1, 1), "updated|restored")

    def test_a_song_with_no_templates_on_offer_is_left_as_it_is(self):
        fake = FakePlayback(offered=False)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "no_templates_offered|restored")
        self.assertEqual(fake.presses()[-3:], ["press BackButton", "press Cancel", "press TransportEditButton"], "Back, Cancel, Edit off: never Submit Request")
        self.assertFalse(fake.updated)
        restored(self, fake)

    def test_nothing_is_ever_pressed_that_plays_stops_or_asks_multitracks(self):
        fake = FakePlayback()
        fake.bus().run("set", "Angels", 2, 1)
        for line in fake.log:
            for word in ("Play", "Stop", "Fade", "Reset", "Submit", "Request", "Settings", "Delete", "Add"):
                self.assertNotIn(word, line)

    def test_a_template_that_did_not_take_is_cancelled(self):
        fake = FakePlayback(ignore_row=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "template_not_chosen|restored")
        self.assertFalse(fake.updated)
        restored(self, fake)

    def test_an_update_that_does_nothing_is_cancelled(self):
        fake = FakePlayback(ignore_update=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "no_update|restored")
        self.assertEqual(fake.presses()[-2:], ["press Cancel", "press TransportEditButton"])
        self.assertFalse(fake.updated)

    def test_an_update_press_that_was_lost_is_made_once_more(self):
        fake = FakePlayback(lost_updates=1)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "updated|restored")
        self.assertEqual(fake.presses().count("press " + pl.LB_DONE), 2)
        fake = FakePlayback(lost_updates=2)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "no_update|restored")
        self.assertEqual(fake.presses().count("press " + pl.LB_DONE), 2, "never a third time")
        self.assertFalse(fake.updated)

    def test_a_window_that_never_opens_turns_edit_off_again(self):
        fake = FakePlayback(popover_never=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "no_popover|restored")
        self.assertEqual(fake.presses()[-1], "press TransportEditButton")
        restored(self, fake)

    def test_a_lyrics_bus_row_that_will_not_open_is_cancelled(self):
        fake = FakePlayback(open_stuck=True)
        reply = fake.bus().run("set", "Angels", 2, 1)
        self.assertTrue(reply.startswith("no_picker|"), reply)
        self.assertEqual(fake.presses()[-2:], ["press Cancel", "press TransportEditButton"])
        restored(self, fake)

    def test_edit_that_does_not_come_on_changes_nothing(self):
        fake = FakePlayback(edit_stuck=True)
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1), "no_edit_on|restored")
        self.assertEqual(fake.clicks, [])

    def test_a_song_on_another_template_is_changed_when_the_request_says_so(self):
        for choice in ("ProPresenter 2 Line Template", "ProPresenter 4 Line Template"):
            fake = FakePlayback()
            fake.choice = choice
            self.assertEqual(fake.bus().run("set", "Angels", 2, 1, current=choice), "updated|restored")
            self.assertEqual(fake.choice, "ProPresenter 1 Line Template")
            restored(self, fake)

    def test_what_is_not_a_propresenter_template_is_never_replaced(self):
        for choice in ("User Cues", "Somebody's Own Pack"):          # User Cues here: it changed since the library was read
            fake = FakePlayback()
            fake.choice = choice
            self.assertEqual(fake.bus().run("set", "Angels", 2, 1, current="ProPresenter 2 Line Template"), "not_user_cues_on_screen|restored")
            self.assertEqual(fake.choice, choice)
            self.assertFalse(fake.updated)

    def test_a_song_that_shows_the_template_already_is_left_alone(self):
        fake = FakePlayback()
        fake.choice = "ProPresenter 1 Line Template"
        self.assertEqual(fake.bus().run("set", "Angels", 2, 1, current="ProPresenter 2 Line Template"), "already_set|restored")
        self.assertFalse(fake.updated)

    def test_a_song_that_already_has_another_choice_is_not_touched(self):
        fake = FakePlayback()
        fake.choice = "ProPresenter 2 Line Template"
        fake.rebuild()
        fake.screen = "normal"
        reply = fake.bus().run("set", "Angels", 2, 1)
        self.assertEqual(reply, "not_user_cues_on_screen|restored")
        self.assertFalse(fake.updated)

    def test_running_out_of_time_still_puts_the_screen_back(self):
        fake = FakePlayback()
        fake.cost = 0.005                                              # a walk of the window costs about 3 s: the budget goes in the middle of the run
        reply = fake.bus(budget=5.0).run("set", "Angels", 2, 1)
        self.assertTrue(reply.startswith("timeout|"), reply)
        restored(self, fake)
        self.assertEqual([line for line in fake.log if line.startswith("press")][-1], "press TransportEditButton")

    def test_restore_mode_after_a_killed_run_cancels_the_window_and_turns_edit_off(self):
        fake = FakePlayback(start_popover=True)
        self.assertEqual(fake.bus().run("restore"), "restore|restored")
        self.assertEqual(fake.presses(), ["press Cancel", "press TransportEditButton"])
        restored(self, fake)


class FakeChild:
    """The child process: the same code on a fake screen. Collects what was asked of it."""

    def __init__(self, fake, banner=None):
        self.fake, self.calls, self.banner = fake, [], banner

    def __call__(self, mode, title, position, lines, timeout, current=pl.LB_USER_CUES):
        self.calls.append((mode, title, position, lines, timeout))
        self.previous = current
        if isinstance(self.banner, Exception):
            raise self.banner
        out = []
        reply = self.fake.bus(emit=out.append).run(mode, title, position, lines, current)
        out.append(reply)
        return "\n".join(out) + "\n", 0, ""


class SwitchBase(unittest.TestCase):
    def setUp(self):
        self.now = T0
        self.fake = FakePlayback()
        self.child = FakeChild(self.fake)
        self.switch = pl.LyricsBusSwitch(clock=lambda: self.now, sleep=self.sleep, runner=self.child)
        self.idle, self.running, self.missing = 300.0, True, False
        self.db = {"type": -1, "cues": 0, "at": None}                  # what the database copy says; `grows` makes the cues come after Update
        self.row = {"z_pk": 7, "setlistsongid": 4411, "contentid": 25318733}
        self.grows, self.found = 55, True
        self.switch.playback_running = lambda: self.running
        self.switch.idle_seconds = lambda: self.idle
        self.switch.permission_missing = lambda: self.missing
        self.switch.library_song = lambda sid, position: self.row if (self.found and sid == 4411 and position == 2) else None
        self.switch.song_state = self.song_state
        self.own = 0                                                    # what a person put on the Lyrics Bus
        self.switch.song_events = lambda row: (self.own, 900 if self.db["at"] is not None and self.now - self.db["at"] >= self.new_after else 100)
        self.new_after = 12
        self.switch.setlist_titles = lambda: list(self.fake.titles)
        self.config = dict(pl.CFG)
        pl.CFG["lyrics_bus"] = True
        patcher = mock.patch.object(pl.LIB, "refresh", return_value=False)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.addCleanup(lambda: (pl.CFG.clear(), pl.CFG.update(self.config)))

    def sleep(self, seconds):
        self.now += seconds
        self.fake.now += seconds

    def song_state(self, row):
        if self.fake.updated and self.grows and self.db["at"] is None:
            self.db["at"] = self.now
        if self.db["at"] is not None and self.now - self.db["at"] >= 12:         # Playback makes the events about 12 s after Update
            return (0 if self.fake.choice.startswith("ProPresenter 1") else 1, self.grows)
        return (self.db["type"], self.db["cues"])

    def body(self, **kw):
        request = {"setlist_song_id": 4411, "content_id": 25318733, "title": "Angels", "position": 2, "template_lines": 1, "playback_stopped_for_s": 45}
        request.update(kw)
        return json.dumps(request).encode()

    def ask(self, **kw):
        code, answer = self.switch.request(self.body(**kw))
        self.assertEqual(code, 200, answer)
        return answer


class RunTests(SwitchBase):
    def test_the_happy_path_sets_the_template_and_reads_the_cues_back(self):
        answer = self.ask()
        self.assertEqual((answer["state"], answer["cues"]), ("set", 55), answer)
        self.assertEqual(answer["screen"], "restored")
        self.assertEqual(self.child.calls, [("set", "Angels", 2, 1, 60.0)])
        self.assertEqual(self.switch.status()["last"]["state"], "set")

    def test_a_song_on_two_lines_is_changed_to_one(self):
        self.db.update(type=1, cues=40)
        self.fake.choice = "ProPresenter 2 Line Template"
        started = self.now
        answer = self.ask(replace_template=True)
        self.assertEqual((answer["state"], answer["cues"], answer["type_id"], answer["screen"]), ("set", 55, 0, "restored"), answer)
        self.assertEqual(self.child.previous, "ProPresenter 2 Line Template")
        self.assertGreaterEqual(self.now - started, 12, "the cues of the template it had are not taken for the new ones")

    def test_old_events_are_not_taken_for_new_ones(self):
        self.db.update(type=1, cues=40)
        self.fake.choice, self.new_after = "ProPresenter 2 Line Template", 10_000
        answer = self.ask(replace_template=True)
        self.assertEqual((answer["state"], answer["why"]), ("failed", "cues_not_created"), answer)

    def test_a_template_that_is_kept_as_it_was_is_not_called_set(self):
        self.db.update(type=0, cues=40)
        self.fake.choice, self.grows = "ProPresenter 1 Line Template", 0
        answer = self.ask(template_lines=2, replace_template=True)
        self.assertEqual((answer["state"], answer["why"]), ("failed", "cues_not_created"), answer)

    def test_an_unmeasured_id_counts_only_for_two_and_four_lines_from_empty_user_cues(self):
        # Only 1 Line's id (0) is measured. A song that had a template must get exactly the presumed id.
        for before, lines, saved, state in ((-1, 2, 5, "set"), (-1, 4, 5, "set"), (-1, 2, 0, "failed"), (-1, 1, 5, "failed"), (0, 2, 5, "failed")):
            self.setUp()
            self.db.update(type=before, cues=0 if before == -1 else 40)
            self.fake.choice = pl.LB_USER_CUES if before == -1 else "ProPresenter 1 Line Template"
            real = self.switch.song_state
            self.switch.song_state = lambda row, real=real, saved=saved: (saved, 55) if real(row)[1] == 55 else real(row)
            answer = self.ask(template_lines=lines, replace_template=before != -1)
            self.assertEqual(answer["state"], state, (before, lines, saved, answer))

    def test_the_wait_for_the_events_is_at_most_thirty_seconds(self):
        self.grows = 0
        started = self.now
        answer = self.ask()
        self.assertEqual((answer["state"], answer["why"]), ("failed", "cues_not_created"), answer)
        self.assertGreaterEqual(self.now - started, 30)
        self.assertLess(self.now - started, 40)
        restored(self, self.fake)

    def test_a_song_with_no_templates_is_not_offered_and_the_screen_is_put_back(self):
        self.fake.offered = False
        answer = self.ask()
        self.assertEqual((answer["state"], answer["why"]), ("not_offered", "no_templates_offered"), answer)
        restored(self, self.fake)
        self.assertEqual(self.fake.presses()[-2:], ["press Cancel", "press TransportEditButton"])

    def test_the_wrong_song_is_refused_and_cancelled(self):
        self.fake.titles = ["Holy Forever", "Somebody Else"]
        self.switch.setlist_titles = lambda: ["Holy Forever", "Angels"]
        answer = self.ask()
        self.assertEqual((answer["state"], answer["why"]), ("refused", "wrong_song"), answer)
        self.assertEqual(self.fake.presses()[-2:], ["press Cancel", "press TransportEditButton"])
        self.assertFalse(self.fake.updated)

    def test_every_screen_failure_leaves_the_screen_as_it_was(self):
        for flags in ({"ignore_row": True}, {"ignore_update": True}, {"popover_never": True}, {"open_stuck": True}, {"covered": True}):
            self.setUp()
            self.fake.flags.update(flags)
            answer = self.ask()
            self.assertIn(answer["state"], ("failed", "refused"), (flags, answer))
            restored(self, self.fake)
            self.assertEqual(answer["screen"], "restored", (flags, answer))

    def test_a_run_that_is_killed_at_the_hard_limit_is_followed_by_a_short_restore(self):
        self.fake.screen, self.fake.title = "popover", "Angels"          # where a killed run would have left it
        self.fake.rebuild()
        self.fake.log.clear()
        calls = []

        def runner(mode, title, position, lines, timeout, current=pl.LB_USER_CUES):
            calls.append((mode, timeout))
            if mode == "set":
                raise subprocess.TimeoutExpired("x", timeout, output=b"running open_card\n")
            return self.child(mode, title, position, lines, timeout)
        self.switch.runner = runner
        answer = self.ask()
        self.assertEqual((answer["state"], answer["why"]), ("failed", "timeout"), answer)
        self.assertEqual(answer["step"], "open_card")
        self.assertEqual([c[0] for c in calls], ["set", "restore"])
        self.assertEqual(calls[0][1], 60.0, "the hard timeout")
        self.assertEqual(self.fake.screen, "normal", "the restore pressed Cancel and turned Edit off")

    def test_the_accessibility_calls_missing_is_a_failure_that_changed_nothing(self):
        self.switch.runner = lambda *a: ("ax_unavailable|not macOS\n", 0, "")
        answer = self.ask()
        self.assertEqual((answer["state"], answer["why"]), ("failed", "ax_unavailable"), answer)


class RefusalTests(SwitchBase):
    def refused(self, why, **kw):
        answer = self.ask(**kw)
        self.assertEqual((answer["state"], answer["why"]), ("refused", why), answer)
        self.assertEqual(self.child.calls, [], "nothing was asked of Playback's screen")
        self.assertEqual(self.fake.log, [], "nothing was touched")
        self.assertTrue(answer["text"])

    def test_not_idle(self):
        self.idle = 59.0
        self.refused("user_busy")
        self.idle = None
        self.refused("user_busy")

    def test_playback_stopped_for_less_than_thirty_seconds(self):
        self.refused("playback_not_stopped", playback_stopped_for_s=29.9)

    def test_exactly_thirty_seconds_is_enough(self):
        self.assertEqual(self.ask(playback_stopped_for_s=30)["state"], "set")

    def test_playback_not_running(self):
        self.running = False
        self.refused("playback_not_running")

    def test_no_accessibility_permission(self):
        self.missing = True
        self.refused("needs_permission")

    def test_the_setting_off(self):
        pl.CFG["lyrics_bus"] = False
        self.refused("off")

    def test_the_song_is_not_at_that_place_of_the_open_setlist(self):
        self.refused("song_not_found", position=3)
        self.found = False
        self.refused("song_not_found")

    def test_a_persons_own_cues_are_never_touched(self):
        for replace in (False, True):
            self.db.update(cues=12)
            self.refused("own_cues", replace_template=replace)
            self.db.update(cues=0)
            self.own = 1                                                # an event that is not a slide number is a person's work too
            self.refused("own_cues", replace_template=replace)
            self.own = 0

    def test_another_choice_is_left_alone_unless_the_request_says_to_change_it(self):
        self.db.update(cues=0, type=0)
        self.refused("not_user_cues")
        self.db.update(cues=40, type=1)
        self.refused("not_user_cues")
        self.refused("not_user_cues", replace_template=False)
        self.db.update(type=None)
        self.refused("not_user_cues", replace_template=True)

    def test_a_song_that_has_the_one_line_template_already(self):
        self.db.update(cues=40, type=0)
        self.refused("already_set", replace_template=True)

    def test_two_songs_with_one_name_are_never_guessed_at(self):
        self.fake.titles = ["Angels", "angels ", "Crowns Down"]
        self.refused("same_title")

    def test_it_does_not_drive_the_screen_during_the_remote_connections_step(self):
        with pl.REMOTE.flight:
            self.refused("busy")
        self.assertEqual(self.ask()["state"], "set")

    def test_a_local_idle_setting_cannot_lower_the_sixty_second_guard(self):
        pl.CFG["lyrics_bus_idle_s"] = 1.0
        self.idle = 59
        self.refused("user_busy")

    def test_a_second_request_within_ten_minutes_for_the_same_song(self):
        self.assertEqual(self.ask()["state"], "set")
        self.child.fake = self.fake = FakePlayback()
        self.child.calls.clear()
        self.db["at"] = None
        first = self.switch.last_by_song[4411]
        self.now = first + 599
        self.refused("recent")
        self.now = first + 601
        self.assertEqual(self.ask()["state"], "set", "after ten minutes it may run again")

    def test_a_refusal_before_the_screen_does_not_use_up_the_ten_minutes(self):
        self.idle = 1.0
        self.refused("user_busy")
        self.idle = 300.0
        self.assertEqual(self.ask()["state"], "set")

    def test_a_failed_or_not_offered_run_also_counts_as_a_run(self):
        self.fake.offered = False
        self.assertEqual(self.ask()["state"], "not_offered")
        self.fake.log.clear()
        self.child.calls.clear()
        self.refused("recent")

    def test_only_one_run_at_a_time(self):
        self.switch.flight.acquire()
        self.refused("busy")

    def test_a_bad_request_is_a_400_and_nothing_else(self):
        for bad in (b"not json", b"[]", self.body(template_lines=3), self.body(template_lines=True), self.body(position=0), self.body(title=""),
                    self.body(title="a\nb"), self.body(setlist_song_id="4411"), self.body(playback_stopped_for_s="45"), self.body(playback_stopped_for_s=True),
                    self.body(replace_template="yes"), self.body(replace_template=1),
                    json.dumps({"setlist_song_id": 1}).encode(), json.dumps(dict(json.loads(self.body()), extra=1)).encode()):
            code, answer = self.switch.request(bad)
            self.assertEqual(code, 400, bad)
            self.assertIn("error", answer)
        self.assertEqual(self.fake.log, [])


class WireTests(unittest.TestCase):
    """The route: signed like /update, refused otherwise, nothing reaches the switch without a good signature."""
    KEY = "k" * 40

    def setUp(self):
        self.saved = dict(pl.CFG)
        pl.CFG.update(key=self.KEY, allowed_local_ips=[], allow_interfaces=[], allow_clients=[])
        self.server = pl.Server(("127.0.0.1", 0), pl.Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        pl.THROTTLE.table.clear()
        self.addCleanup(self.stop)

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
        pl.CFG.clear()
        pl.CFG.update(self.saved)

    def post(self, body, signed=True, key=None, stamp=None, path="/lyrics-bus", sign_path=None):
        stamp = str(int(stamp if stamp is not None else pl._now()))
        headers = {"Content-Type": "application/json"}
        if signed:
            headers["X-PBL-Time"] = stamp
            headers["X-PBL-Sig"] = pl.sign(key or self.KEY, sign_path or path, stamp, "POST", body)
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        connection.request("POST", path, body=body, headers=headers)
        response = connection.getresponse()
        data = json.loads(response.read().decode() or "{}")
        connection.close()
        return response.status, data

    def body(self):
        return json.dumps({"setlist_song_id": 4411, "content_id": 25318733, "title": "Angels", "position": 2, "template_lines": 1, "playback_stopped_for_s": 45}).encode()

    def test_a_signed_request_reaches_the_switch(self):
        with mock.patch.object(pl.LYRICS, "request", return_value=(200, {"state": "set", "cues": 55})) as asked:
            status, data = self.post(self.body())
        self.assertEqual((status, data), (200, {"state": "set", "cues": 55}))
        self.assertEqual(asked.call_count, 1)

    def test_unsigned_wrongly_signed_old_and_other_target_requests_are_refused_before_the_switch(self):
        with mock.patch.object(pl.LYRICS, "request") as asked:
            self.assertEqual(self.post(self.body(), signed=False)[0], 401)
            self.assertEqual(self.post(self.body(), key="x" * 40)[0], 401)
            self.assertEqual(self.post(self.body(), stamp=pl._now() - 600)[0], 401)
            self.assertEqual(self.post(self.body(), sign_path="/update")[0], 401)
            body = self.body()
            stamp = str(int(pl._now()))
            sig = pl.sign(self.KEY, "/lyrics-bus", stamp, "POST", body)
            connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
            connection.request("POST", "/lyrics-bus", body=body.replace(b"Angels", b"Joy"), headers={"X-PBL-Time": stamp, "X-PBL-Sig": sig})
            self.assertEqual(connection.getresponse().status, 401, "a body swapped under a good signature")
            connection.close()
        self.assertEqual(asked.call_count, 0)

    def test_without_a_key_nothing_is_accepted_not_even_from_this_computer(self):
        pl.CFG["key"] = ""
        with mock.patch.object(pl.LYRICS, "request") as asked:
            status, _ = self.post(self.body(), signed=False)
        self.assertEqual(status, 401)
        self.assertEqual(asked.call_count, 0)

    def test_a_peer_outside_the_local_network_is_refused(self):
        with mock.patch.object(pl, "peer_is_private", return_value=False), mock.patch.object(pl.LYRICS, "request") as asked:
            self.assertEqual(self.post(self.body())[0], 403)
        self.assertEqual(asked.call_count, 0)

    def test_an_address_the_allow_list_does_not_name_is_refused(self):
        with mock.patch.object(pl.Handler, "_permitted", lambda self: (self._json({"error": "not available to this address"}, 403), False)[1]), \
                mock.patch.object(pl.LYRICS, "request") as asked:
            self.assertEqual(self.post(self.body())[0], 403)
        self.assertEqual(asked.call_count, 0)

    def test_a_bad_request_through_the_wire_is_a_400(self):
        status, data = self.post(b'{"setlist_song_id": 1}')
        self.assertEqual(status, 400)
        self.assertIn("error", data)

    def test_the_route_is_in_the_index_and_health_says_how_the_last_run_ended(self):
        self.assertIn("POST /lyrics-bus", pl.INDEX["endpoints"])
        with mock.patch.object(pl.LIB, "refresh", return_value=False):
            self.assertIn("lyrics_bus", pl.LIB.health())
            self.assertIs(pl.LIB.health()["lyrics_bus"]["replace"], True)


class DatabaseTests(unittest.TestCase):
    """The two reads on a real SQLite table with Playback's column names."""

    def setUp(self):
        import sqlite3
        db = sqlite3.connect(":memory:")
        db.row_factory = sqlite3.Row
        db.execute("create table ZMIDIEVENT (Z_PK integer, ZSONG integer, ZBUSID integer, ZNOTE integer)")
        self.db = db
        self.addCleanup(db.close)
        patcher = mock.patch.object(pl.LIB, "query", lambda sql, *args: [dict(r) for r in db.execute(sql, args)])
        patcher.start()
        self.addCleanup(patcher.stop)

    def add(self, *rows):
        self.db.executemany("insert into ZMIDIEVENT values (?, ?, ?, ?)", rows)

    def test_what_a_person_put_on_the_lyrics_bus(self):
        switch, row = pl.LyricsBusSwitch(), {"z_pk": 7}
        self.assertEqual(switch.song_events(row), (0, None))
        self.add((3, 7, 2, 40), (4, 8, 1, 19))                         # another bus, another song
        self.assertEqual(switch.song_events(row), (0, None))
        self.add((5, 7, 1, 19), (9, 7, 1, 19), (12, 7, 1, 60))
        self.assertEqual(switch.song_events(row), (3, 9))


class ModuleTests(unittest.TestCase):
    def test_the_version_was_raised_and_the_sums_name_this_file(self):
        self.assertEqual(pl.__version__, "0.7.2")
        sums = open(os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper", "SHA256SUMS")).read()
        source = open(os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper", "playback_library.py"), "rb").read()
        self.assertIn("%s  playback_library.py" % hashlib.sha256(source).hexdigest(), sums)

    def test_it_never_writes_playbacks_database(self):
        source = open(os.path.join(HERE, "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper", "playback_library.py")).read()
        block = source[source.index("# ---------------------------------------------------------------- lyrics_bus"):source.index("LYRICS = LyricsBusSwitch()")]
        for word in ("update ZSONG", "insert into", "delete from", "UPDATE ", "INSERT ", "executescript", "mode=rw"):
            self.assertNotIn(word, block)


if __name__ == "__main__":
    unittest.main()
