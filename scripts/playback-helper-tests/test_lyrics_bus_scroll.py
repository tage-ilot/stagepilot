"""The Library Link brings the Lyrics Bus row into view (helper 0.7.1). A song's settings are a list, and Playback puts only the rows that are in
view into the accessibility tree. The fake list here has the rows, the heights and the places measured on Playback 8.5.4 with a rented song
(the song's name is made up): rows outside the view are not in the tree, the places change with scrolling, the list moves a moment after it was
asked to, and a row that is not in view does not take a press. Which way of scrolling the real Playback takes needs the tracks Mac.

Run:  python3 -m unittest discover -s scripts/playback-helper-tests -v   (Python 3.9 or newer)"""
import sys
import unittest
from unittest import mock

import test_lyrics_bus as base
from test_lyrics_bus import FakePlayback, Node, pl

TOP, BOTTOM = 46.0, 547.0               # the list on the screen; the title bar covers its top down to 84
RENTED = [("AXStaticText", "Rented on this device.", 97, 59)]
# (role, name, y when the list is at its top, height) for a rented song; a song of one's own starts 74 points higher.
ROWS = [("AXHeading", "Arrangements", 171, 30), ("AXButton", "Arrangement, Default", 201, 30), ("AXStaticText", "Restore From Cloud", 231, 30),
        ("AXStaticText", "Save to Cloud", 262, 30), ("AXStaticText", "Save As New", 293, 30), ("AXHeading", "Content", 337, 30),
        ("AXButton", "Tracks, All", 367, 30), ("AXHeading", "Key & Tempo", 411, 29), ("AXButton", "Key, G", 441, 30),
        ("AXStaticText", "Tempo, 118", 471, 39), ("AXHeading", "Duration", 524, 30), ("AXStaticText", "Start Point, 0:00", 555, 39),
        ("AXStaticText", "End Point, 3:48", 594, 39), ("AXStaticText", "5 Second Fade Out", 633, 38), ("AXHeading", "Pad Player", 685, 30),
        ("AXStaticText", "Start Pad With Song", 715, 38), ("AXButton", "Angels, Song Pad", 752, 40), ("AXStaticText", "Intro/Outro Only", 792, 38),
        ("AXHeading", "MIDI Out", 881, 30), ("AXButton", "Lyrics Bus", 911, 30), ("AXStaticText", "ProPresenter Playlist, Off", 942, 39),
        ("AXStaticText", "ProPresenter Playlist Item, Off", 981, 39), ("AXGenericElement", "At the start of the song, send a note.", 1020, 87)]


class ScrollingPlayback(FakePlayback):
    """`ways`: what scrolls this list (`page`, `row_page`, `show`, `wheel`). Flags: `own` (not rented), `no_bus` (the row never comes),
    `to_top` (the settings come back at their top after a template was chosen), `other_song_after` (the window changes to another song when it
    was scrolled), `many` (a list of templates longer than the window), `lost` (that many steps are lost), `person` (somebody takes the mouse)."""

    def __init__(self, ways=("page",), **flags):
        self.ways, self.at, self.coming, self.scrolls = ways, 0.0, None, []
        self.mouse, self.mouse_log, self.wheels, self.kept = (900.0, 700.0), [], [], 0.0
        super().__init__(**flags)
        self.cost = 0.0002

    def rows(self):
        if self.screen == "picker":
            names = ["User Cues"] + (["Pack %d" % n for n in range(20)] if self.flags.get("many") else [])
            names += ["ProPresenter %d Line Template" % n for n in (1, 2, 4)]
            return [("AXStaticText", name, 84 + 33 * n, 33) for n, name in enumerate(names)]
        rows = [r for r in ROWS if not (self.flags.get("no_bus") and r[1] == "Lyrics Bus")]
        return [(role, name, y - 74, h) for role, name, y, h in rows] if self.flags.get("own") else RENTED + rows

    def most(self):
        last = self.rows()[-1]
        return max(0.0, last[2] + last[3] + 13 - BOTTOM)

    def rebuild(self):
        super().rebuild()
        if self.screen not in ("popover", "picker") or (self.screen == "picker" and not self.offered):
            return
        settings = self.screen == "popover"
        ident = "SongMenuItemDetailsTableView" if settings else "SongMenuSongDetailsLyricCuesTableView"
        table = next(n for n in self.tree.walk() if n.ident == ident)
        table.kids = []
        for role, name, y, h in self.rows():
            y -= self.at
            if y >= BOTTOM or y + h <= TOP:
                continue                                                # not in view: not in the tree
            box, cell = (167.0, y, 278.0, float(h)), pl.LB_ROW if not settings else pl.LB_LYRICS_BUTTON if name == "Lyrics Bus" else ""
            if name == "Lyrics Bus":
                name = "Lyrics Bus, %s" % (self.chosen or self.choice)
            node = Node(role, "", None, name, None, cell, "1", box)
            if role != "AXHeading":
                group = Node("AXGroup", "", None, None, None, cell, "1", box)
                group.kids, node.parent = [node], group
                node = group
            node.parent = table
            table.kids.append(node)

    def in_view(self, node):
        return 84 <= node.box[1] + node.box[3] / 2 <= BOTTOM

    def ask(self, way, by):
        """The list was asked to move: it does, 0.15 s later, when this way works here."""
        self.scrolls.append(way)
        if way not in self.ways or self.screen not in ("popover", "picker"):
            return
        if self.flags.get("lost"):
            self.flags["lost"] -= 1
            return
        self.coming = (self.now + 0.15, min(self.most(), max(0.0, self.at + by)))

    def windows(self):
        if self.coming and self.now >= self.coming[0]:
            moved, self.at, self.coming = self.coming[1] != self.at, self.coming[1], None
            if moved and self.flags.get("other_song_after"):
                self.title = "Somebody Else"
            self.rebuild()
        return super().windows()

    def perform(self, node, action):
        super().perform(node, action)
        whole = node.ident in ("SongMenuItemDetailsTableView", "SongMenuSongDetailsLyricCuesTableView")
        if action == "AXScrollDownByPage":
            self.ask("page" if whole else "row_page", 463)
        elif action == "AXScrollToVisible":
            below, above = node.box[1] + node.box[3] - BOTTOM, node.box[1] - 84
            self.ask("show", below + 1 if below > -1 else min(0, above))
        return True

    def press(self, node):
        if node.ident in (pl.LB_LYRICS_BUTTON, pl.LB_ROW) and not self.in_view(node):
            self.log.append("press refused, not in view")
            return False
        return super().press(node)

    def _row(self, template):
        done = super()._row(template)
        self.at = 0.0 if self.flags.get("to_top") else self.kept
        self.rebuild()
        return done

    def _act(self, node):
        before, kept = self.screen, self.at
        super()._act(node)
        if self.screen == "picker" and before == "popover":
            self.kept, self.at = kept, 0.0
            self.rebuild()
        elif self.screen == "popover" and before == "picker":
            self.at = self.kept
            self.rebuild()
        elif self.screen == "edit":
            self.at = 0.0

    # the pointer and the wheel
    def pointer(self):
        self.spend()
        return self.mouse

    def move_pointer(self, x, y):
        self.spend()
        self.mouse = (x, y)
        self.mouse_log.append(self.mouse)
        return True

    def scroll_wheel(self, distance):
        self.wheels.append((self.mouse, self.is_front, distance))
        self.ask("wheel", distance)
        if self.flags.get("person"):
            self.mouse = (20.0, 20.0)
        return True

    def names_in_list(self):
        table = next(n for n in self.tree.walk() if n.ident == "SongMenuItemDetailsTableView")
        return [n.desc for n in table.walk() if n.desc]


def on_list(point):
    return 167 <= point[0] <= 445 and 84 <= point[1] <= 547


class DoubleTests(unittest.TestCase):
    def test_the_fake_list_shows_what_the_real_one_showed(self):
        fake = ScrollingPlayback(start_popover=True)
        for at, first, last in ((0, "Rented on this device.", "Duration"), (181, "Arrangement, Default", "Start Pad With Song"),
                                (360, "Key & Tempo", "MIDI Out")):
            fake.at = float(at)
            fake.rebuild()
            names = fake.names_in_list()
            self.assertEqual((names[0], names[-1]), (first, last))


class ScrollTests(unittest.TestCase):
    def run_it(self, fake, title="Angels", lines=1, **kw):
        lines_out = []
        reply = fake.bus(emit=lines_out.append).run("set", title, 2, lines, **kw)
        self.assertEqual(fake.screen, "normal", "the screen is as a person left it: %s" % fake.log)
        for point, front, _distance in fake.wheels:
            self.assertTrue(on_list(point) and front, "the wheel only over the list and with Playback in front")
        return reply, pl.progress_steps("\n".join(lines_out))[0]

    def test_the_row_is_reached_and_set_with_each_way_of_scrolling(self):
        # "show" moves the list only until the last row is whole, and then there can be a gap: the wheel goes on from there.
        for ways in (("page",), ("row_page",), ("wheel",), ("show", "wheel")):
            for own in (False, True):
                way = ways[-1]
                fake = ScrollingPlayback(ways=ways, own=own)
                reply, steps = self.run_it(fake)
                self.assertEqual(reply, "updated|restored", (way, own, fake.log))
                self.assertEqual(fake.choice, "ProPresenter 1 Line Template")
                said = [name for name, _ in steps if name.startswith("scrolled_by_")]
                self.assertIn(way + "_", said[0], "the log says which way worked")
                self.assertEqual(bool(fake.wheels), way == "wheel", "the wheel only when nothing else moves the list")
                self.assertEqual(len(fake.clicks), 1, "the one click is the one on the card")

    def test_the_pointer_goes_back_to_where_it_was(self):
        fake = ScrollingPlayback(ways=("wheel",))
        self.assertEqual(self.run_it(fake)[0], "updated|restored")
        self.assertEqual(fake.mouse, (900.0, 700.0))
        self.assertTrue(on_list(fake.mouse_log[0]))

    def test_a_person_who_takes_the_mouse_keeps_it(self):
        fake = ScrollingPlayback(ways=("wheel",), person=True)
        self.run_it(fake)
        self.assertEqual(fake.mouse_log.count((900.0, 700.0)), 0, "the pointer is not pulled out of a person's hand")

    def test_no_wheel_when_something_covers_the_list_or_playback_is_not_in_front(self):
        for spoil in ("covered", "behind"):
            fake = ScrollingPlayback(ways=("wheel",))
            real = fake.click_point

            def click(x, y, fake=fake, real=real, spoil=spoil):
                done = real(x, y)
                if spoil == "covered":
                    fake.flags["covered"] = True
                else:
                    fake.is_front = False
                return done
            fake.click_point = click
            self.assertEqual(self.run_it(fake)[0], "no_lyrics_bus_row|restored", spoil)
            self.assertEqual(fake.wheels, [], spoil)
            self.assertEqual(fake.mouse, (900.0, 700.0), spoil)

    def test_a_list_that_does_not_scroll_ends_soon_and_changes_nothing(self):
        fake = ScrollingPlayback(ways=())
        reply, steps = self.run_it(fake)
        self.assertEqual(reply, "no_lyrics_bus_row|restored")
        self.assertLessEqual(len(fake.scrolls), 8, "each way twice")
        self.assertIn("scrolled_by_nothing", [name for name, _ in steps])
        self.assertLess(dict(steps)["scroll"], pl.LB_SCROLL_S)
        self.assertFalse(fake.updated)
        self.assertEqual(fake.presses()[-2:], ["press Cancel", "press TransportEditButton"])

    def test_a_row_that_never_comes_ends_at_the_end_of_the_list(self):
        for ways in (("page",), ("show",), ("page", "row_page", "show", "wheel")):
            fake = ScrollingPlayback(ways=ways, no_bus=True)
            reply, steps = self.run_it(fake)
            self.assertEqual(reply, "no_lyrics_bus_row|restored", ways)
            self.assertLessEqual(dict(steps)["scroll"], pl.LB_SCROLL_S + 3)
            self.assertFalse(fake.updated)
            self.assertNotIn("press " + pl.LB_LYRICS_BUTTON, fake.log)

    def test_one_lost_step_is_not_the_end_of_the_list(self):
        self.assertEqual(self.run_it(ScrollingPlayback(ways=("page",), lost=1))[0], "updated|restored")

    def test_another_song_after_scrolling_is_cancelled(self):
        fake = ScrollingPlayback(other_song_after=True)
        self.assertEqual(self.run_it(fake)[0], "wrong_song|restored")
        self.assertNotIn("press " + pl.LB_LYRICS_BUTTON, fake.log)
        self.assertFalse(fake.updated)

    def test_the_wrong_song_is_not_scrolled_at_all(self):
        fake = ScrollingPlayback(titles=("Holy Forever", "Somebody Else"))
        self.assertEqual(self.run_it(fake)[0], "wrong_song|restored")
        self.assertEqual(fake.scrolls, [])

    def test_the_choice_is_read_again_when_the_settings_come_back_at_their_top(self):
        fake = ScrollingPlayback(to_top=True)
        self.assertEqual(self.run_it(fake)[0], "updated|restored")
        self.assertEqual(fake.choice, "ProPresenter 1 Line Template")

    def test_a_template_below_the_window_is_scrolled_to(self):
        for ways in (("page",), ("wheel",), ("show", "wheel")):
            fake = ScrollingPlayback(ways=ways, many=True)
            self.assertEqual(self.run_it(fake, lines=4)[0], "updated|restored", (ways, fake.log))
            self.assertEqual(fake.choice, "ProPresenter 4 Line Template")

    def test_another_choice_than_expected_is_left_alone_after_scrolling_too(self):
        fake = ScrollingPlayback()
        fake.choice = "Somebody's Own Pack"
        self.assertEqual(self.run_it(fake)[0], "not_user_cues_on_screen|restored")
        self.assertFalse(fake.updated)

    def test_a_song_without_templates_is_still_told_apart(self):
        fake = ScrollingPlayback(offered=False)
        self.assertEqual(self.run_it(fake)[0], "no_templates_offered|restored")

    def test_slow_playback_runs_out_of_time_and_the_screen_is_put_back(self):
        fake = ScrollingPlayback(ways=("show",))
        fake.cost = 0.004
        reply, _ = self.run_it(fake)
        self.assertIn(reply.split("|")[0], ("timeout", "no_lyrics_bus_row"), reply)
        self.assertTrue(reply.endswith("|restored"), reply)
        self.assertLess(fake.now, pl.LB_HARD_S)
        self.assertFalse(fake.updated)


class CheckNowTests(base.SwitchBase):
    """A person's Check now may try a song again at once; anything else is told how long to wait and how the last try ended."""

    def setUp(self):
        super().setUp()
        self.fake = self.child.fake = ScrollingPlayback(no_bus=True)

    def test_recent_says_how_long_and_how_the_last_try_ended(self):
        first = self.ask()
        self.assertEqual((first["state"], first["why"], first["screen"]), ("refused", "no_lyrics_bus_row", "restored"))
        self.now = self.switch.last_by_song[4411] + 185
        again = self.ask()
        self.assertEqual((again["why"], again["retry_after_s"], again["last"]), ("recent", 415, "refused"))
        self.assertEqual(len(self.child.calls), 1)

    def test_check_now_tries_again_but_not_while_somebody_uses_the_computer(self):
        self.ask()
        self.fake = self.child.fake = ScrollingPlayback()
        self.idle = 59.0
        self.assertEqual(self.ask(check_now=True)["why"], "user_busy")
        self.idle = 300.0
        self.assertEqual(self.ask(check_now=False)["why"], "recent")
        self.assertEqual(self.ask(check_now=True)["state"], "set")

    def test_check_now_must_be_true_or_false(self):
        self.assertEqual(self.switch.request(self.body(check_now="yes"))[0], 400)


class OwnInputTests(base.SwitchBase):
    """macOS counts the helper's own click as input (measured: the idle time starts again at the click on a song's card)."""

    def setUp(self):
        super().setUp()
        self.clicked = 2.0                                             # the run's last own click, this long after it began
        real = self.switch.runner

        def runner(*args):
            began = self.now
            out, code, err = real(*args)
            lines = out.splitlines()
            if self.clicked is not None:
                lines.insert(-1, "own_input %.3f" % (began + self.clicked))
            return "\n".join(lines) + "\n", code, err
        self.switch.runner = runner
        self.began = self.now
        self.assertEqual(self.ask()["state"], "set")
        self.child.calls.clear()

    def next_song(self, last_input):
        """Asks again (as for the next song) with the Mac's last input at that time."""
        self.child.fake = self.fake = base.FakePlayback()
        self.db["at"] = None
        self.idle = self.now - last_input
        self.assertLess(self.idle, 60)
        return self.ask(check_now=True)

    def test_the_next_song_does_not_wait_for_the_helpers_own_click(self):
        self.assertEqual(self.next_song(self.began + 2.1)["state"], "set")

    def test_a_person_after_that_click_stops_it(self):
        answer = self.next_song(self.began + 3.5)
        self.assertEqual((answer["state"], answer["why"]), ("refused", "user_busy"), answer)
        self.assertEqual(self.child.calls, [])

    def test_a_run_without_its_own_click_or_killed_excuses_nothing(self):
        self.switch.own_input = None
        self.assertEqual(self.next_song(self.began + 2.1)["why"], "user_busy")
        self.idle = 300.0
        self.clicked = None
        self.assertEqual(self.ask(check_now=True)["state"], "set")
        self.assertIsNone(self.switch.own_input)

    def test_the_line_is_read_and_does_not_disturb_the_reply(self):
        self.assertEqual(pl.own_input_at("step a 0.1\nown_input 12.500\nupdated|restored\n"), 12.5)
        for text in ("", None, "own_input x\n", "updated|restored\n"):
            self.assertIsNone(pl.own_input_at(text))


class NativeTests(unittest.TestCase):
    def test_the_wheel_turns_down_for_a_row_further_down(self):
        lib = mock.MagicMock()
        api = pl.AXNative(4242, loader=lambda path: lib)
        self.assertTrue(api.scroll_wheel(270.4))
        self.assertEqual(lib.CGEventCreateScrollWheelEvent.call_args[0], (None, 0, 1, -270))

    @unittest.skipUnless(sys.platform == "darwin", "needs macOS")
    def test_macos_has_the_calls_and_says_where_the_pointer_is(self):
        import os
        api = pl.AXNative(os.getpid())
        self.addCleanup(api.close)
        self.assertTrue(api._pointer_calls())
        point = api.pointer()
        self.assertTrue(point is None or len(point) == 2)


if __name__ == "__main__":
    unittest.main()
