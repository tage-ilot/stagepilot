"""A structural test of the screen scripts the ProPresenter Link sends to a Mac.

The scripts drive ProPresenter's own Search panel and Import dialog by typing, and they can only run on a Mac with a real
ProPresenter, never in CI. What CAN be checked here is that the safety checks around the typing are still in the text, so
nobody removes them by accident:

* before EVERY `keystroke` / `key code` the script asserts that ProPresenter is the front app and that the field meant to
  receive the keys has the keyboard (`assertFocus`), so keys never go to anything else;
* after the song number is typed, the Search field is read back and must equal the number exactly (case sensitive), else
  `ERR|type the song number|...` with at most 40 characters of what it held;
* after the name is typed, the Name field is read back and must equal the name exactly, the other text fields of the dialog
  must still hold what they held before, and the Library must still read Songs (`verifyDialog`), again right before Import;
* the helper's script copies match the app, except playlist-add until the helper is next signed (see test_helper.py).

This proves the text is there, NOT that it works in ProPresenter: that needs the rig.

    python3 -m unittest discover -s scripts/propresenter-link-tests
"""

import os
import posixpath
import re
import sys
import unittest
from fnmatch import fnmatchcase

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
GUI = os.path.join(ROOT, "crates", "stagepilot-propresenter", "assets", "gui")
HELPER = os.path.join(ROOT, "crates", "stagepilot-propresenter", "assets", "propresenter-link", "propresenter_link.py")

KEYS = re.compile(r"^\s*(keystroke|key code)\b")


def read(name):
    with open(os.path.join(GUI, name), encoding="utf-8", newline="") as handle:
        return handle.read()


def code_lines(text):
    """(number, text) of every line that is code: no blank lines and no `--` comment lines."""
    return [(n, line) for n, line in enumerate(text.split("\n"), 1) if line.strip() and not line.strip().startswith("--")]


def handler(text, name):
    match = re.search(r"^on %s\(.*?^end %s$" % (name, name), text, re.S | re.M)
    return match.group(0) if match else ""


class ScriptAttributes(unittest.TestCase):
    def test_the_helper_playlist_add_reference_is_protected_from_line_ending_conversion(self):
        screen = "crates/stagepilot-propresenter/src/link/screen.rs"
        with open(os.path.join(ROOT, screen), encoding="utf-8") as handle:
            include = re.search(r'\bconst PLAYLIST_ADD: &str\s*=\s*include_str!\("([^"]+)"\)', handle.read())
        if include is None:
            self.fail("could not find the script used by the Rust helper parity test")
        script = posixpath.normpath(posixpath.join(posixpath.dirname(screen), include.group(1)))
        parts = script.split("/")
        text = None
        # Read the repo's root rules without Git; its simple globs match one path component at a time.
        with open(os.path.join(ROOT, ".gitattributes"), encoding="utf-8") as handle:
            for line in handle:
                fields = line.split()
                if not fields or fields[0].startswith("#"):
                    continue
                pattern, *attributes = fields
                components = pattern.lstrip("/").split("/")
                target = parts if "/" in pattern else parts[-1:]
                if len(components) != len(target) or not all(map(fnmatchcase, target, components)):
                    continue
                for attribute in attributes:
                    if attribute in ("-text", "text", "!text") or attribute.startswith("text="):
                        text = attribute  # the last matching assignment wins
        self.assertEqual(text, "-text", f"{script} must be marked -text in .gitattributes")


class ImportScript(unittest.TestCase):
    def setUp(self):
        self.text = read("import_song.applescript")
        self.code = code_lines(self.text)

    def test_every_keystroke_is_right_after_a_focus_check_on_the_field_that_gets_it(self):
        keys = [(n, line) for n, line in self.code if KEYS.match(line)]
        self.assertEqual(len(keys), 8, "the keystrokes and key codes the script has: %r" % [k[1].strip() for k in keys])
        for index, (number, line) in enumerate(self.code):
            if not KEYS.match(line):
                continue
            before = self.code[index - 1][1].strip()
            self.assertRegex(before, r"^my assertFocus\(procName, .+, \"[A-Za-z ]+\"\)$", "line %d: %s" % (number, line.strip()))
        # The check names the right target for each key.
        targets = [self.code[i - 1][1].strip() for i, (_, line) in enumerate(self.code) if KEYS.match(line)]
        self.assertEqual([re.search(r"\"([^\"]+)\"\)$", t).group(1) for t in targets],
                         ["Search field"] * 6 + ["Name field"] * 2)

    def test_the_focus_check_wants_the_front_app_and_the_focused_field_and_stops_otherwise(self):
        body = handler(self.text, "assertFocus")
        self.assertTrue(body, "assertFocus is missing")
        self.assertIn("frontmost of process procName", body)
        self.assertIn("focused of target", body)
        self.assertRegex(body, r"if isFront is not true then error")
        self.assertRegex(body, r"if hasFocus is not true then error")

    def test_the_song_number_is_read_back_and_must_be_the_number_exactly(self):
        # One digit at a time (a whole number typed at once can leave the list at the number without its last digit).
        self.assertIn("repeat with ch in (characters of songId)", self.text)
        typed = self.text.index("keystroke (ch as text)")
        after = self.text[typed:typed + 700]
        self.assertIn("set held to my textOf(field)", after)
        self.assertIn("if not my sameText(held, songId) then error", after)
        self.assertIn("instead of the song number", after)
        self.assertIn("my shortText(held)", after, "what the field held is printed, shortened")
        # ... inside the step that is named in the error line the engine shows.
        self.assertLess(self.text.index('set stepName to "type the song number"'), typed)
        self.assertLess(typed, self.text.index('set stepName to "read the search result"'))

    def test_the_comparison_is_case_sensitive_and_what_is_printed_is_at_most_forty_characters(self):
        self.assertRegex(handler(self.text, "sameText"), r"considering case\s+return \(\(a as text\) is equal to \(b as text\)\)")
        short = handler(self.text, "shortText")
        self.assertIn("if n > 40 then set n to 40", short)
        self.assertIn('"?"', short, "control characters are not printed")

    def test_the_name_is_read_back_the_other_fields_are_unchanged_and_the_library_is_still_songs(self):
        body = handler(self.text, "verifyDialog")
        self.assertTrue(body, "verifyDialog is missing")
        self.assertIn("my sameText(held, songName)", body, "the Name field must equal the name")
        self.assertIn("my sameText(nowHeld, item i of heldBefore)", body, "the other text fields must hold what they held")
        self.assertIn('my sameText(my textOf(libraryPopup), "Songs")', body, "the Library must still read Songs")
        # The values are read BEFORE the name is typed, compared right after, and again right before Import is pressed.
        before_typing = self.text.index("set end of heldBefore to my textOf(f)")
        typing = self.text.index("keystroke songName")
        checks = [m.start() for m in re.finditer(r"my verifyDialog\(textFields, heldBefore, nameIndex, songName, libraryPopup\)", self.text)]
        self.assertEqual(len(checks), 2)
        self.assertLess(before_typing, typing)
        self.assertLess(typing, checks[0])
        self.assertLess(checks[0], self.text.index("click playlistPopup"))
        self.assertLess(self.text.index("click playlistPopup"), checks[1])
        self.assertLess(checks[1], self.text.index('click button "Import" of dlg'))

    def test_an_error_cancels_the_dialog_and_closes_the_panel_and_prints_err_with_the_step(self):
        self.assertIn("my closeEverything(procName)", self.text.split("on error msg", 1)[1])
        self.assertIn('return "ERR|" & stepName & "|" & msg', self.text)
        self.assertIn('click button "Cancel" of dlg', handler(self.text, "closeEverything"))

    def test_every_error_exit_closes_the_search_panel_first_and_a_panel_that_stays_is_said(self):
        # One handler answers every error of `run`, and it closes everything BEFORE it answers: a Search panel left open makes the
        # next run's Search click CLOSE it (the button toggles). That includes a title that does not match the song asked for.
        run = self.text[self.text.index("on run argv"):]
        handler_at = run.index("on error msg")
        body, on_error = run[:handler_at], run[handler_at:]
        self.assertEqual(on_error.count('return "ERR|'), 1)
        self.assertLess(on_error.index("my closeEverything(procName)"), on_error.index('return "ERR|'))
        self.assertIn("The Search panel could not be closed", on_error)
        # Nothing before the handler answers ERR by itself or returns anything but the success line.
        self.assertNotIn('"ERR|', body)
        self.assertEqual(set(re.findall(r'^\s*return (.*)$', body, re.M)), {'"OK|" & songName & ".pro"'})
        self.assertIn('error "The search shows another song', body)
        # No `try` around an error statement swallows it before the handler: the title check is not inside one.
        title_check = body.index('error "The search shows another song')
        opened = len(re.findall(r"^\s*try$", body[:title_check], re.M)) - len(re.findall(r"^\s*end try$", body[:title_check], re.M))
        self.assertEqual(opened, 1, "only run's own try is open at the title check")
        # The panel is closed by its own close button, then by the toolbar's Search button (it toggles), then by a Close button.
        close = handler(self.text, "closeEverything")
        self.assertIn('subrole of b is "AXCloseButton"', close)
        self.assertIn('click button "Search" of toolbar 1 of window "ProPresenter"', close)
        self.assertIn('is "Close"', close)
        self.assertIn("my findWindow(procName, \"AXFloatingWindow\") is missing value", close)
        self.assertNotRegex(close, r"keystroke|key code")

    def test_the_number_must_be_digits_before_anything_is_typed(self):
        self.assertIn('"0123456789" does not contain (ch as text)', self.text)
        self.assertLess(self.text.index('"0123456789" does not contain'), self.text.index('set stepName to "find ProPresenter"'))


class PlaylistAddScript(unittest.TestCase):
    """BUILD-22D: with a long Playback library the right click landed below the list, no menu opened and the keys that followed started a
    slide and a video on the live outputs. No key may be sent unless a context menu is verified open right before it."""

    def setUp(self):
        self.text = read("playlist_add.applescript")
        self.code = code_lines(self.text)

    def test_the_only_key_is_sent_by_a_handler_that_checks_for_an_open_menu_first(self):
        anywhere = re.compile(r"\bkey code\b")
        keys = [(n, line) for n, line in self.code if anywhere.search(line)]
        self.assertEqual(len(keys), 1, [k[1].strip() for k in keys])
        index = [i for i, (_, line) in enumerate(self.code) if anywhere.search(line)][0]
        self.assertRegex(self.code[index - 1][1].strip(), r"^if not \(my menuIsOpen\(procName\)\) then error ")
        self.assertEqual(self.code[index - 2][1].strip(), "my assertFront(procName)")
        # BUILD-26A: the look reads the window once and stops at the first menu; every key after that asks the remembered menu only.
        look = handler(self.text, "findMenu")
        self.assertIn('entire contents of window "ProPresenter"', look)
        self.assertIn('(role of e) is "AXMenu"', look)
        self.assertIn("set my knownMenu to e", look)
        kept = handler(self.text, "rememberedMenuIsOpen")
        self.assertNotIn("entire contents", kept)
        self.assertIn('(theRole is "AXMenu")', kept)
        either = handler(self.text, "menuIsOpen")
        self.assertLess(either.index("my rememberedMenuIsOpen()"), either.index("my findMenu(procName)"))

    def test_a_run_reads_the_whole_window_at_most_twice_and_looks_for_the_menu_once(self):
        """BUILD-26A: System Events answers about 64 ms per element (598 in the window = 38 s per full read on the iMac). The first
        version read the whole window before every key: 8 and more reads, past the 300 s. Counted in the text of the script."""
        code = "\n".join(line for _, line in self.code)
        run = code[code.index("on run argv"):]
        self.assertEqual(code.count("entire contents of"), 4)   # the menu look + 3 reads, of which a run goes through 2
        self.assertEqual(run.count("entire contents of"), 3)
        self.assertEqual(run.count("my rowsNamedMany("), 3)
        self.assertNotIn("rowsNamed(", code)
        self.assertEqual(run.count("my menuIsOpen("), 1)
        self.assertEqual(code.count("my findMenu("), 1)
        self.assertNotIn("openMenuCount", code)
        loop = run[run.index("repeat ((libraryCount - 1) + playlistIndex) times"):]
        loop = loop[:loop.index("end repeat")]
        for scan in ("entire contents", "rowsNamedMany", "findMenu", "menuIsOpen("):
            self.assertNotIn(scan, loop)
        # the self-stop and the guard before Return
        self.assertIn("property slowAfter : 240", self.text)
        self.assertIn('return "ERR|slow|"', run)
        self.assertLess(run.index("my checkTime()", run.index("repeat ((libraryCount")), run.index("my pressMenuKey(procName, 36)"))

    def test_the_row_is_scrolled_into_its_list_and_the_menu_is_verified_before_any_key(self):
        run = self.text[self.text.index("on run argv"):]
        scroll = run.index("my bringIntoView(els, rowIdx, rowIdx, lf, scriptDir, procName)")
        inside = run.index("my pointInside(rx, ry, lf)")
        click = run.index("rclick.swift")
        opened = run.index("if not (my menuIsOpen(procName)) then error \"The row's right-click menu did not open")
        first_key = run.index("my pressMenuKey(")
        self.assertLess(scroll, inside)
        self.assertLess(inside, click)
        self.assertLess(click, opened)
        self.assertLess(opened, first_key)
        # Escape is sent the same way and only while a menu is open.
        close = handler(self.text, "closeMenus")
        self.assertLess(close.index("if not (my menuIsOpen(procName)) then return"), close.index("my pressMenuKey(procName, 53)"))

    def test_select_item_and_the_library_scripts_press_no_key_at_all(self):
        for name in ("select_item.applescript", "select_library.applescript", "check_access.applescript"):
            for number, line in self.code_of(name):
                self.assertIsNone(re.search(r"\bkey code\b|\bkeystroke\b", line), "%s line %d: %s" % (name, number, line.strip()))

    @staticmethod
    def code_of(name):
        return code_lines(read(name))


class OtherScripts(unittest.TestCase):
    def test_only_the_import_script_types_and_the_others_press_no_keys(self):
        for name in sorted(os.listdir(GUI)):
            if name == "import_song.applescript" or not name.endswith(".applescript"):
                continue
            for number, line in code_lines(read(name)):
                if name == "playlist_add.applescript":
                    # The Add to list has no names: Down, Right, Down x N, Return (and Escape to close a menu after an error). Since
                    # BUILD-22D every one of them goes through `pressMenuKey` (see PlaylistAddScript), so no line names a key by number.
                    keys = re.findall(r"key code (\d+)", line)
                    self.assertEqual(keys, [], "%s line %d: %s" % (name, number, line.strip()))
                    if not KEYS.match(line):
                        self.assertNotIn("click at", line)
                    continue
                self.assertIsNone(KEYS.match(line), "%s line %d sends keys: %s" % (name, number, line.strip()))
                self.assertNotIn("click at", line, "%s line %d clicks a position" % (name, number))

    def test_the_helpers_unchanged_scripts_match_the_ones_that_ship_with_stagepilot(self):
        with open(HELPER, encoding="utf-8", newline="") as handle:
            helper = handle.read()
        for variable, name in (("CHECK_ACCESS_APPLESCRIPT", "check_access.applescript"), ("IMPORT_SONG_APPLESCRIPT", "import_song.applescript"),
                               ("SELECT_LIBRARY_APPLESCRIPT", "select_library.applescript")):
            self.assertIn("%s = r'''%s'''\n" % (variable, read(name)), helper, "%s differs from %s" % (variable, name))


if __name__ == "__main__":
    unittest.main()
