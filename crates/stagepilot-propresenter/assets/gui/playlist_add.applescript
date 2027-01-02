-- ProPresenter Link: add ONE song to a playlist through ProPresenter's own screen, the way a person does it: right-click the song's row
-- in the library list, choose Add to > the playlist (ProPresenter puts it at the END of the playlist), then say where the song's row
-- must be dragged so that it sits right after the item it belongs after. It is only used for a copy that ProPresenter lists but has
-- not opened, which its API refuses in a playlist.
-- Arguments: 1 the library (it is already selected on screen), 2 the song's row (the file's name without .pro), 3 the playlist's name,
-- 4 the playlist's place among the playlists from 0, 5 how many playlists ProPresenter lists, 6 the item the song goes right after
-- ("" leaves it at the end), 7 the folder of the screen programs, 8 how many libraries ProPresenter lists, 9 (optional) "move": only
-- move a song that is already in the playlist. Values are only ever compared with what is on screen, never typed.
-- It touches only: the menu entry Window > ProPresenter (only when ProPresenter's main window is closed), the mouse wheel over the list
-- that holds the row it needs, the one row named like the song (a right-click menu on it), that menu's Add to entry and ONE entry of
-- its submenu, and the playlist's own row in the sidebar (one click).
-- BUILD-22D: a list shows only part of its rows; the others are still in the screen tree, below the list's edge, where a click lands on
-- another panel. Every row is scrolled fully into its list (scroll.swift, a real mouse wheel) and read again BEFORE it is clicked.
-- A key goes to ProPresenter ONLY through pressMenuKey, which first checks that ProPresenter is the front app and that a context menu
-- really is open in its window. With no menu nothing is pressed (a key sent into ProPresenter's main window can start a slide or a
-- video on the live outputs) and the answer is an ERR that says so. Escape is sent the same way, never blind.
-- BUILD-26A: System Events answers about 64 ms per screen element (598 elements in the window: about 38 s for ONE read of every
-- element's role, measured on the iMac). The first version read the whole window before EVERY key and four more times for rows, so one
-- add needed 8 and more whole reads and ran past its 300 s. Now a run reads the whole window TWICE (rowsNamedMany: the rows are found in
-- one pass) and looks for the context menu once (findMenu, which stops at the first menu: the first of six AXMenu elements is at place
-- 170 of 598); every later key only asks the one menu element that was found whether it is still an AXMenu (menuIsOpen).
-- The script stops itself after 240 s (slowAfter) with ERR|slow|<where it was>, closing a menu it opened, so ProPresenter is not left
-- with a menu open when StagePilot's 300 s run out.
-- Prints ADDED (the song's row is in the playlist panel; nothing to drag), ADDED|<why it could not be moved> (the same: the caller
-- reads the playlist back, this script cannot count its items), DRAG|x1|y1|x2|y2 (drag the song's row from the first point to the
-- second), ERR|slow|<where it was> (240 s were not enough: the caller reads the playlist back to see whether the song went in) or
-- ERR|<step>|<reason> (the song was not added, or it could not be told; nothing was triggered).
-- BUILD-AG24 (ProPresenter 19.0.1, measured): the Add to submenu's entries DO have titles (LIBRARY, every library, PLAYLIST, every playlist) and
-- AXPress on the playlist's title adds the song with its arrangement, with no key. A 10th argument chooses the way: `titles` (the default of
-- StagePilot: AXPress on the entry named Add to, then on the title after PLAYLIST that is the playlist's name; a library may have the same
-- name, so only a title after PLAYLIST counts; no key is pressed, so it may run while something is live) or `keys` (the arrow-key way of
-- BUILD-22D, only for a submenu with no readable titles and only while the screen is clear: the caller decides). `titles` answers
-- ERR|choose Add to and the playlist|NO_TITLES... when the submenu has no readable titles, with the menu closed again.
-- The keys' way: the entry at the playlist's place is used, and only when the menu has exactly as many entries as there are playlists.
-- Any other count stops here with nothing added.

-- The script gives up after this many seconds (StagePilot waits 300 s for it, so the answer still arrives and a menu can be closed).
property slowAfter : 240
-- When the run started, and where it is now in words (only for the ERR|slow answer; never a name from the screen).
property startedAt : missing value
property reached : "starting"
-- The first AXMenu element found by findMenu: where the open context menu was (see menuIsOpen).
property knownMenu : missing value
-- The folder of the small screen programs (find_rows.swift and the mouse programs).
property programFolder : ""
-- false in the by-title way (something may be live): then no key is sent, not even the Escape that closes a menu.
property keysAllowed : true

-- At most 40 characters, on one line, safe to print: control characters become ? and | becomes /.
on shortText(v)
	set t to v as text
	set out to ""
	set n to count of characters of t
	if n > 40 then set n to 40
	repeat with i from 1 to n
		set c to character i of t
		set charCode to id of c
		if charCode < 32 or charCode is 127 then
			set out to out & "?"
		else if c is "|" then
			set out to out & "/"
		else
			set out to out & c
		end if
	end repeat
	if (count of characters of t) > 40 then set out to out & "..."
	return out
end shortText

-- Exactly the same text: letters in the same case.
on sameText(a, b)
	considering case
		return ((a as text) is equal to (b as text))
	end considering
end sameText

-- The text a row element shows, "" when it has none.
on textOf(e)
	try
		tell application "System Events" to set v to value of e
		if v is missing value then return ""
		return v as text
	on error
		return ""
	end try
end textOf

-- Before every click or key: ProPresenter is the front app. Else an error, so nothing is done anywhere else.
on assertFront(procName)
	set isFront to false
	tell application "System Events"
		try
			set isFront to (frontmost of process procName)
		end try
	end tell
	if isFront is not true then error "ProPresenter is not the front app, so nothing was clicked."
end assertFront

-- Stops the run, with nothing more pressed, once it has taken longer than slowAfter. Never call it inside a `try` that hides the error.
on checkTime()
	if ((current date) - (my startedAt)) > (my slowAfter) then error "SLOW|" & (my reached)
end checkTime

-- Whether `shown` is the row's text: exactly the name, or the name and ProPresenter's ` - [ library ]` suffix.
on nameMatches(shown, wanted)
	if my sameText(shown, wanted) then return true
	considering case
		if shown starts with (wanted & " - [ ") then return true
	end considering
	return false
end nameMatches

-- Adds one row to the k-th list of `found` (outside any System Events block, where a list is only a list).
on noteRow(found, k, rowInfo)
	set theRows to item k of found
	set end of theRows to rowInfo
	set item k of found to theRows
end noteRow

-- The places in `els` that are worth a look, told by find_rows.swift, which reads the whole window in about 3 s (System Events needs about
-- 0.1 s per element: 150 s and more with a library of 272 songs open). `what` is "rows" (the elements whose text is or starts with one of
-- the names in `wanted`) or "menu" (the first open menu). It only says WHERE to look: the caller reads each of those elements again and
-- compares it exactly. Without those hints, it can look for a menu everywhere, but cannot tell titles from library labels.
on placesToLook(els, what, wanted)
	set oldDelims to AppleScript's text item delimiters
	try
		set theCommand to "/usr/bin/xcrun swift " & quoted form of ((my programFolder) & "find_rows.swift") & " " & what
		repeat with nm in wanted
			set theCommand to theCommand & " " & quoted form of ((contents of nm) as text)
		end repeat
		set answer to do shell script theCommand
		set AppleScript's text item delimiters to "|"
		set parts to text items of answer
		set AppleScript's text item delimiters to oldDelims
		if ((item 1 of parts) as integer) is (count of els) then
			set places to {}
			repeat with n from 2 to (count of parts)
				set end of places to (item n of parts) as integer
			end repeat
			return places
		end if
	end try
	set AppleScript's text item delimiters to oldDelims
	if what is "rows" then error "Could not identify the row titles on screen."
	set places to {}
	repeat with n from 1 to (count of els)
		set end of places to n
	end repeat
	return places
end placesToLook

-- Every row element of the main window whose text is exactly one of the names in `wanted`, found in ONE pass over `els` (the pass is
-- the expensive part: one System Events question per element). The answer has one list per name, in the order of `wanted`; each is a
-- list of {index into els, x, y, width, height}. It stops the run when it takes longer than slowAfter (every 20 elements).
on rowsNamedMany(els, wanted)
	set found to {}
	repeat with k from 1 to (count of wanted)
		set end of found to {}
	end repeat
	set places to my placesToLook(els, "rows", wanted)
	tell application "System Events"
		repeat with placeNo from 1 to (count of places)
			set idx to item placeNo of places
			if idx mod 20 is 0 then my checkTime()
			try
				set e to item idx of els
				set r to role of e
				if r is "AXStaticText" or r is "AXTextField" then
					set shown to my textOf(e)
					repeat with k from 1 to (count of wanted)
						if my nameMatches(shown, item k of wanted) then
							set p to position of e
							set s to size of e
							my noteRow(found, k, {idx, (item 1 of p), (item 2 of p), (item 1 of s), (item 2 of s)})
						end if
					end repeat
				end if
			end try
		end repeat
	end tell
	return found
end rowsNamedMany

-- Looks for an open context menu in ProPresenter's main window: the first AXMenu element in its screen tree (0 without a menu, 7 right
-- after a right click on a visible row, measured on the rig; the first is at place 170 of 598). It stops at the first one and
-- REMEMBERS it in knownMenu, so the checks that follow ask only that element. Any trouble reading the window counts as "no menu", so
-- no key is sent. With no menu open it reads every element (about 38 s): that is the case that ends in an error anyway.
on findMenu(procName)
	set my knownMenu to missing value
	try
		tell application "System Events"
			tell process procName
				set menuEls to entire contents of window "ProPresenter"
			end tell
		end tell
		set places to my placesToLook(menuEls, "menu", {})
		tell application "System Events"
			repeat with placeNo from 1 to (count of places)
				try
					set e to item (item placeNo of places) of menuEls
					if (role of e) is "AXMenu" then
						set my knownMenu to e
						return true
					end if
				end try
			end repeat
		end tell
	end try
	return false
end findMenu

-- Whether the menu that findMenu found is still open: its element, asked at the place where it was found, still says AXMenu. One question
-- (about 0.1 s) instead of a read of the whole window. A menu that closed leaves nothing at that place that says AXMenu (an element
-- that cannot be read, or another kind of element, is "closed"). It can miss one thing the whole read would not: a menu that opened at
-- ANOTHER place after the first one closed; menuIsOpen then looks again with findMenu, so that is only slower, never a wrong "closed".
on rememberedMenuIsOpen()
	if (my knownMenu) is missing value then return false
	try
		set theMenu to my knownMenu
		tell application "System Events" to set theRole to role of theMenu
		return (theRole is "AXMenu")
	on error
		return false
	end try
end rememberedMenuIsOpen

-- A context menu is open in ProPresenter's main window right now: the remembered menu still is, or a new look finds one.
on menuIsOpen(procName)
	if my rememberedMenuIsOpen() then return true
	return my findMenu(procName)
end menuIsOpen

-- THE ONLY PLACE A KEY IS SENT. ProPresenter must be the front app and a context menu must be open right now, else an error and no key.
on pressMenuKey(procName, theCode)
	if (my keysAllowed) is not true then error "Keys are not allowed in this run, so no key was pressed."
	my assertFront(procName)
	if not (my menuIsOpen(procName)) then error "ProPresenter's right-click menu is not open, so no key was pressed."
	tell application "System Events" to key code theCode
end pressMenuKey

-- Closes a right-click menu that is still open: Escape, at most three times, and only while a menu is verified open.
on closeMenus(procName)
	repeat 3 times
		try
			if not (my menuIsOpen(procName)) then return
			my pressMenuKey(procName, 53)
			delay 0.3
		end try
	end repeat
end closeMenus

-- Closes the context menu that is still open: AXCancel on the menu itself, then (only while it still is open, and only when keys are allowed) Escape through pressMenuKey.
on closeOpenMenu(procName)
	try
		if my rememberedMenuIsOpen() then
			set theMenu to my knownMenu
			tell application "System Events" to perform action "AXCancel" of theMenu
			delay 0.4
		end if
	end try
	try
		if (my keysAllowed) and (my rememberedMenuIsOpen()) then my closeMenus(procName)
	end try
end closeOpenMenu

-- One entry of a menu: {identifier, title, enabled}. A missing identifier or title is "".
on readEntry(theMenu, i)
	set ident to ""
	set t to ""
	set en to true
	tell application "System Events"
		try
			set ident to (value of attribute "AXIdentifier" of (item i of (UI elements of theMenu))) as text
		end try
		try
			set t to (title of (item i of (UI elements of theMenu))) as text
		end try
		try
			set en to (enabled of (item i of (UI elements of theMenu)))
		end try
	end tell
	if ident is "missing value" then set ident to ""
	if t is "missing value" then set t to ""
	return {ident, t, (en is not false)}
end readEntry

-- How many entries the menu has.
on entryCount(theMenu)
	tell application "System Events" to return (count of (UI elements of theMenu))
end entryCount

-- The place of the ONE enabled entry whose identifier is `wantedIdent` (when it is not empty) or whose title is `wantedTitle` (when it is
-- not empty), searched from place `fromAt` on (a heading is found with needEnabled false). An error that says what was there when it is not there, is there twice or is disabled.
on findEntry(theMenu, wantedIdent, wantedTitle, fromAt, what, needEnabled)
	set hits to {}
	set n to my entryCount(theMenu)
	repeat with i from fromAt to n
		set info to my readEntry(theMenu, i)
		set isIt to false
		if wantedIdent is not "" and (my sameText((item 1 of info), wantedIdent)) then set isIt to true
		if wantedTitle is not "" and (my sameText((item 2 of info), wantedTitle)) then set isIt to true
		if isIt then set end of hits to i
	end repeat
	if (count of hits) is 0 then error "The menu has no entry " & what & " (it has: " & (my entryTitles(theMenu)) & "), so nothing was pressed."
	if (count of hits) is not 1 then error "The menu has " & what & " " & (count of hits) & " times, so the right one cannot be told and nothing was pressed."
	set theInfo to my readEntry(theMenu, (item 1 of hits))
	if needEnabled and (item 3 of theInfo) is not true then error "The menu entry " & what & " is disabled, so nothing was pressed."
	return item 1 of hits
end findEntry

-- The titles of the entries of a menu, for a sentence.
on entryTitles(theMenu)
	set out to ""
	set n to my entryCount(theMenu)
	repeat with i from 1 to n
		set info to my readEntry(theMenu, i)
		set t to item 2 of info
		if t is "" then set t to (item 1 of info)
		if t is not "" then set out to out & " / " & t
	end repeat
	return my shortText(out)
end entryTitles

-- AXPress on one entry of a menu.
on pressEntry(theMenu, i)
	tell application "System Events" to perform action "AXPress" of (item i of (UI elements of theMenu))
end pressEntry

-- The submenu of the entry at place i (opened by pressing the entry): its menu element.
on submenuOf(theMenu, i)
	tell application "System Events" to return (menu 1 of (item i of (UI elements of theMenu)))
end submenuOf

-- Chooses Add to > the playlist by TITLE, with no key: AXPress on the menu's entry titled Add to, then on the submenu's entry whose title is
-- the playlist's, searched only AFTER the entry titled PLAYLIST (a library may have the same name). Answers "pressed", or "no titles" when
-- no entry of the submenu has a readable title (nothing was pressed in it). Any other trouble (not there, disabled, there twice) is an error.
on addToByTitle(theMenu, playlistName)
	set addAt to my findEntry(theMenu, "", "Add to", 1, "Add to", true)
	my checkTime()
	my pressEntry(theMenu, addAt)
	delay 0.8
	set subMenu to my submenuOf(theMenu, addAt)
	set n to my entryCount(subMenu)
	set readable to 0
	repeat with i from 1 to n
		set info to my readEntry(subMenu, i)
		if (item 2 of info) is not "" then set readable to readable + 1
	end repeat
	if readable is 0 then return "no titles"
	set headAt to my findEntry(subMenu, "", "PLAYLIST", 1, "PLAYLIST in the Add to list", false)
	set pickAt to my findEntry(subMenu, "", playlistName, headAt + 1, "\"" & my shortText(playlistName) & "\" after PLAYLIST in the Add to list", true)
	my checkTime()
	my pressEntry(subMenu, pickAt)
	return "pressed"
end addToByTitle

-- The titles of a menu's entries, joined, for a sentence that says what was there.
on titlesOf(theMenu)
	set out to ""
	tell application "System Events"
		try
			repeat with k from 1 to (count of menu items of theMenu)
				try
					set tt to (title of menu item k of theMenu) as text
					if tt is not "" and tt is not "missing value" then set out to out & " / " & tt
				end try
			end repeat
		end try
	end tell
	return my shortText(out)
end titlesOf

-- The playlist's row must be in the sidebar exactly once, else an error (said before the song is added when it can be).
on needOnePlaylistRow(plRows, playlistName)
	if (count of plRows) is not 1 then error "The playlist \"" & my shortText(playlistName) & "\" is not exactly once in the sidebar, so it could not be looked at."
end needOnePlaylistRow

-- ProPresenter's floating Search panel and every click and every typed key need ProPresenter to be the ACTIVE app. Before anything is
-- clicked or typed (also when its main window already exists): ProPresenter is made the front process and the script waits (up to
-- about 3 s) until `frontmost` reads true; else the one error below and nothing is touched.
on bringToFront(procName)
	repeat with attempt from 0 to 12
		set isFront to false
		tell application "System Events"
			try
				set isFront to (frontmost of process procName)
			end try
		end tell
		if isFront is true then return
		if attempt is 12 then exit repeat
		tell application "System Events"
			try
				set frontmost of process procName to true
			end try
		end tell
		delay 0.25
	end repeat
	error "ProPresenter could not be brought to the front."
end bringToFront

-- {x, y, width, height} of an element, read now.
on frameOf(e)
	tell application "System Events"
		set p to position of e
		set s to size of e
	end tell
	return {(item 1 of p), (item 2 of p), (item 1 of s), (item 2 of s)}
end frameOf

-- The visible frame {x, y, width, height} of the scrolling list that holds the element at `idx` of `els`: the first AXScrollArea above it.
on listFrameOf(els, idx)
	tell application "System Events"
		set cur to item idx of els
		repeat 12 times
			set cur to value of attribute "AXParent" of cur
			if (role of cur) is "AXScrollArea" then
				set p to position of cur
				set s to size of cur
				return {(item 1 of p), (item 2 of p), (item 1 of s), (item 2 of s)}
			end if
		end repeat
	end tell
	error "The list that holds the row could not be found on screen."
end listFrameOf

-- Only inspect the list that holds each exact title match; never test the row's y against the visible frame.
on panelRows(els, hits, sidebarFrame)
	set out to {}
	repeat with r in hits
		my checkTime()
		set f to my listFrameOf(els, (item 1 of r))
		set dx to (item 1 of f) - (item 1 of sidebarFrame)
		if dx >= -2 and dx <= 2 and (item 2 of f) >= ((item 2 of sidebarFrame) + (item 4 of sidebarFrame)) then set end of out to contents of r
	end repeat
	return out
end panelRows

-- Whether the point lies inside the frame.
on pointInside(x, y, f)
	if x < (item 1 of f) or x > ((item 1 of f) + (item 3 of f)) then return false
	if y < (item 2 of f) or y > ((item 2 of f) + (item 4 of f)) then return false
	return true
end pointInside

-- Mouse wheel clicks (about 22 points each; a negative number moves the rows up) that bring a point `delta` below the list's middle to it.
on wheelClicks(delta)
	set n to (delta / 22) as integer
	if n > 30 then set n to 30
	if n < -30 then set n to -30
	if n is 0 then
		if delta >= 0 then
			set n to 1
		else
			set n to -1
		end if
	end if
	return 0 - n
end wheelClicks

-- Scrolls the list `lf` with the mouse wheel (scroll.swift) until the rows at `idxTop` and `idxBottom` of `els` (the same row for one
-- row) lie fully inside it, reading their places again after every turn. At most 20 turns of 30 lines (about 13000 points: 600
-- rows; ten turns of 12 lines ended after 120 rows, so the last songs of a library of 272 could not be reached). true when they are inside, else false.
on bringIntoView(els, idxTop, idxBottom, lf, scriptDir, procName)
	set margin to 3
	set listTop to item 2 of lf
	set listHeight to item 4 of lf
	if listHeight < 60 then return false
	repeat with attempt from 0 to 20
		my checkTime()
		set tf to my frameOf(item idxTop of els)
		set bf to my frameOf(item idxBottom of els)
		set spanTop to item 2 of tf
		set spanBottom to (item 2 of bf) + (item 4 of bf)
		if (spanBottom - spanTop) > (listHeight - 2 * margin) then return false
		if spanTop >= (listTop + margin) and spanBottom <= (listTop + listHeight - margin) then return true
		if attempt is 20 then return false
		set delta to ((spanTop + spanBottom) div 2) - (listTop + (listHeight div 2))
		set wheelBy to my wheelClicks(delta)
		set wx to (item 1 of lf) + ((item 3 of lf) div 2)
		set wy to listTop + (listHeight div 2)
		my assertFront(procName)
		do shell script "/usr/bin/xcrun swift " & quoted form of (scriptDir & "scroll.swift") & " " & wx & " " & wy & " " & wheelBy
		delay 0.6
	end repeat
	return false
end bringIntoView

-- The point to click on a row that is inside its list: the left part of the row's text (never past the list's edge), in the middle of its height.
on clickPoint(rf)
	set halfW to (item 3 of rf) div 2
	if halfW > 60 then set halfW to 60
	return {((item 1 of rf) + halfW), ((item 2 of rf) + ((item 4 of rf) div 2))}
end clickPoint

-- ProPresenter's main window can be closed while the program runs (only a dialog is left): Window > ProPresenter opens it again.
on ensureMainWindow(procName)
	my bringToFront(procName)
	tell application "System Events"
		tell process procName
			if exists window "ProPresenter" then return
			try
				click menu item "ProPresenter" of menu "Window" of menu bar 1
			on error
				error "ProPresenter's main window is closed and the Window menu could not open it."
			end try
		end tell
	end tell
	repeat 20 times
		tell application "System Events" to set isOpen to (exists window "ProPresenter" of process procName)
		if isOpen then
			my bringToFront(procName)
			return
		end if
		delay 0.25
	end repeat
	error "ProPresenter's main window did not open."
end ensureMainWindow

on run argv
	set procName to "ProPresenter"
	set stepName to "start"
	set menuMayBeOpen to false
	set verified to false
	set moveOnly to false
	set my startedAt to (current date)
	set my reached to "starting"
	set my knownMenu to missing value
	set my keysAllowed to true
	try
		if (count of argv) is not 8 and (count of argv) is not 9 and (count of argv) is not 10 then error "The script needs the library, the song, the playlist, its place, how many playlists there are, the item to go after, the folder of the screen programs and how many libraries there are (and \"move\" or \"add\", and \"titles\" or \"keys\")."
		set libraryName to item 1 of argv
		set itemName to item 2 of argv
		set playlistName to item 3 of argv
		set playlistIndex to (item 4 of argv) as integer
		set playlistCount to (item 5 of argv) as integer
		set afterName to item 6 of argv
		set scriptDir to item 7 of argv
		set my programFolder to scriptDir
		set libraryCount to (item 8 of argv) as integer
		-- A ninth argument "move": the song is already in the playlist (a first try could not move it): nothing is added again, the
		-- playlist is selected again and only the place of the song's row is worked out.
		set moveOnly to ((count of argv) > 8 and (item 9 of argv) is "move")
		-- A tenth argument says how Add to is chosen: by title (no key) or with the arrow keys (the old way, the default without it).
		set useKeys to true
		if (count of argv) is 10 then
			if (item 10 of argv) is "titles" then
				set useKeys to false
				set my keysAllowed to false
			else if (item 10 of argv) is not "keys" then
				error "The way to choose Add to is titles or keys."
			end if
		end if
		if itemName is "" or playlistName is "" then error "The song or the playlist has no name."
		if playlistIndex < 0 or playlistCount < 1 or playlistIndex >= playlistCount then error "The playlist's place is not valid."

		set stepName to "find ProPresenter"
		tell application "System Events"
			if not (exists process procName) then error "ProPresenter is not running."
		end tell
		set stepName to "open the main window"
		my ensureMainWindow(procName)
		my assertFront(procName)

		-- One System Events snapshot holds the playlist's sidebar row and the song's row in the list below it (including offscreen rows).
		-- Scope the song lookup to that lower list so a library name can never stand in for it. A move-only run
		-- (the song is already in the playlist) reads the window later, once the playlist is selected, and needs no library row.
		if not moveOnly then
			set stepName to "find the song's row"
			set my reached to "looking at the window for the song's row (nothing was pressed yet)"
			tell application "System Events"
				tell process procName
					set w to window "ProPresenter"
					-- The window's elements are read once into a list and taken one by one (see select_library.applescript).
					set els to entire contents of w
				end tell
			end tell
			set found to my rowsNamedMany(els, {itemName, playlistName})
			set plRows to item 2 of found
			my needOnePlaylistRow(plRows, playlistName)
			set plf to my listFrameOf(els, (item 1 of (item 1 of plRows)))
			set libraryRows to my panelRows(els, (item 1 of found), plf)
			if (count of libraryRows) is 0 then error "The song's row \"" & my shortText(itemName) & "\" is not in the list on screen. Select the library " & libraryName & " in ProPresenter."
			if (count of libraryRows) is not 1 then error "There are " & (count of libraryRows) & " rows named \"" & my shortText(itemName) & "\" on screen, so the right one cannot be told."
			set rowIdx to item 1 of (item 1 of libraryRows)

			-- The list shows only part of the library: the row may be below its edge. Scroll it in, then read its place again.
			set stepName to "scroll the song's row into view"
			set my reached to "scrolling the song's row into view (nothing was pressed yet)"
			set lf to my listFrameOf(els, rowIdx)
			if not (my bringIntoView(els, rowIdx, rowIdx, lf, scriptDir, procName)) then error "The song's row \"" & my shortText(itemName) & "\" was not on screen (the list shows only part of the library and the row could not be scrolled into view), so nothing was pressed."
			if not (my nameMatches(my textOf(item rowIdx of els), itemName)) then error "The song's row \"" & my shortText(itemName) & "\" changed while the list was scrolled, so nothing was pressed."

			set stepName to "open the row's menu"
			my assertFront(procName)
			set rowFrame to my frameOf(item rowIdx of els)
			set rowPoint to my clickPoint(rowFrame)
			set rx to item 1 of rowPoint
			set ry to item 2 of rowPoint
			if not (my pointInside(rx, ry, lf)) then error "The song's row is not inside the visible list, so it was not clicked and nothing was pressed."
			-- A real right click (AppleScript's own AXShowMenu opens nothing on this list). The menu is then driven by the keyboard:
			-- ProPresenter 19's menu has no names AppleScript can read.
			my checkTime()
			set my reached to "right-clicking the song's row (menu level 1)"
			set menuMayBeOpen to true
			do shell script "/usr/bin/xcrun swift " & quoted form of (scriptDir & "rclick.swift") & " " & rx & " " & ry
			delay 0.9
			my assertFront(procName)
			-- The ONE look at the whole window for the menu: it stops at the first menu and remembers it (findMenu).
			if not (my menuIsOpen(procName)) then error "The row's right-click menu did not open, so no key was pressed and nothing was triggered."

			set stepName to "choose Add to and the playlist"
			if useKeys then
				-- Add to is the first entry; its list holds the libraries (the one shown now is greyed out and skipped by the arrow keys),
				-- then the playlists in ProPresenter's order. First enabled entry + (other libraries) + (the playlist's place).
				-- Every key is checked against the open menu by pressMenuKey, Return included: the check asks the remembered menu element
				-- only (about 0.1 s), so a key still never goes anywhere without a menu that is open at that moment.
				set my reached to "choosing Add to in the row's menu (menu level 1)"
				my pressMenuKey(procName, 125)
				delay 0.4
				set my reached to "opening the Add to list (menu level 2)"
				my pressMenuKey(procName, 124)
				delay 0.7
				set downsWanted to (libraryCount - 1) + playlistIndex
				set downsPressed to 0
				repeat ((libraryCount - 1) + playlistIndex) times
					my checkTime()
					set my reached to "pressing Down in the Add to list (menu level 2), key " & (downsPressed + 1) & " of " & downsWanted
					my pressMenuKey(procName, 125)
					set downsPressed to downsPressed + 1
					delay 0.25
				end repeat
				-- Once more right before Return: the time, then the menu itself (pressMenuKey), so a late answer never presses it blind.
				my checkTime()
				set my reached to "waiting to press Return on the playlist's entry (menu level 2; Return was not pressed)"
				my pressMenuKey(procName, 36)
				set menuMayBeOpen to false
				set my reached to "waiting after Return (the song may be in the playlist)"
				delay 1.2
			else
				-- No key: the entries are chosen by their titles (AXPress), while ProPresenter may have something live.
				set my reached to "choosing Add to and the playlist by their titles (no key)"
				set pressed to my addToByTitle(my knownMenu, playlistName)
				if pressed is not "pressed" then error "NO_TITLES: the Add to list has no readable titles, so nothing was added and no key was pressed."
				set menuMayBeOpen to false
				set my reached to "waiting after the playlist's entry (the song may be in the playlist)"
				delay 1.2
			end if
		end if

		-- The song is in the playlist only when its row is in the playlist panel. Before that, nothing below can say the song was
		-- added: a step that fails answers ERR (the caller reads the playlist back, and goes on with the next song when it is unchanged).
		-- After that the song IS in the playlist: nothing below is an error, it only says why it was not moved.
		set stepName to "find the song in the playlist"
		try
			-- The lower list of the sidebar shows ONE thing: the library or the playlist that is selected. Select the playlist.
			-- The playlist's row is the one the first read of the window found (nothing is read again); only a move-only run, which
			-- did not read the window yet, reads it now. Its text is checked again below before it is clicked.
			set my reached to "looking for the playlist's row in the sidebar"
			my assertFront(procName)
			if moveOnly then
				tell application "System Events"
					tell process procName
						set els to entire contents of window "ProPresenter"
					end tell
				end tell
				set plRows to item 1 of (my rowsNamedMany(els, {playlistName}))
				my needOnePlaylistRow(plRows, playlistName)
			end if
			set plIdx to item 1 of (item 1 of plRows)
			set plf to my listFrameOf(els, plIdx)
			if not (my bringIntoView(els, plIdx, plIdx, plf, scriptDir, procName)) then error "The playlist \"" & my shortText(playlistName) & "\" is not on screen (its list shows only part of the playlists and the row could not be scrolled into view), so it was not clicked."
			if not (my nameMatches(my textOf(item plIdx of els), playlistName)) then error "The playlist's row changed while the list was scrolled, so it was not clicked."
			set plFrame to my frameOf(item plIdx of els)
			set plPoint to my clickPoint(plFrame)
			if not (my pointInside((item 1 of plPoint), (item 2 of plPoint), plf)) then error "The playlist's row is not inside the visible list, so it was not clicked."
			my assertFront(procName)
			do shell script "/usr/bin/xcrun swift " & quoted form of (scriptDir & "click.swift") & " " & (item 1 of plPoint) & " " & (item 2 of plPoint)
			delay 1.5
			set my reached to "reading the playlist panel for the song's row (the song may be in the playlist)"
			my assertFront(procName)
			tell application "System Events"
				tell process procName
					set els to entire contents of window "ProPresenter"
				end tell
			end tell
			-- The song's row and the row it goes after are found in ONE read; the places of the second are read again after the scroll.
			set wanted to {itemName}
			if afterName is not "" then set end of wanted to afterName
			set found to my rowsNamedMany(els, wanted)
			set seen to my panelRows(els, (item 1 of found), plf)
			if (count of seen) is 0 then
				if moveOnly then return "ADDED|The song's row is not in the playlist panel on screen, so it was not moved."
				error "The song's row is not in the playlist on screen, so the song was not added; nothing was triggered."
			end if
			set verified to true
			if afterName is "" then return "ADDED"
			set playlistRow to missing value
			repeat with r in seen
				if playlistRow is missing value then
					set playlistRow to contents of r
				else if (item 3 of r) > (item 3 of playlistRow) then
					set playlistRow to contents of r
				end if
			end repeat
			-- A long playlist: its new row (the lowest) may be below the list's edge. Scroll it in first.
			set songIdx to item 1 of playlistRow
			set my reached to "scrolling the new row in the playlist panel (the song is in the playlist)"
			set slf to my listFrameOf(els, songIdx)
			if not (my bringIntoView(els, songIdx, songIdx, slf, scriptDir, procName)) then return "ADDED|The song's row is below the visible part of the playlist panel and could not be scrolled into view, so it was not moved."
			-- Every place is read again now that the list has moved: the rows the one read found are asked for their frame again.
			set songFrame to my frameOf(item songIdx of els)
			set candidates to {}
			set afterRows to item 2 of found
			repeat with n from 1 to (count of afterRows)
				try
					set candIdx to item 1 of (item n of afterRows)
					if (my listFrameOf(els, candIdx)) is slf then
						set cf to my frameOf(item candIdx of els)
						set end of candidates to {candIdx, (item 1 of cf), (item 2 of cf), (item 3 of cf), (item 4 of cf)}
					end if
				end try
			end repeat
			set afterRow to missing value
			repeat with c in candidates
				-- A header and a song start at different x in the playlist panel: only "above the song" counts.
				set aboveBy to (item 2 of songFrame) - (item 3 of c)
				if aboveBy > 0 then
					if afterRow is missing value then
						set afterRow to contents of c
					else if (item 3 of c) > (item 3 of afterRow) then
						set afterRow to contents of c
					end if
				end if
			end repeat
			if afterRow is missing value then return "ADDED|The item \"" & my shortText(afterName) & "\" is not above the song in the playlist panel, so it was not moved."
			-- Both rows must be inside the list at once: the drag runs from one to the other.
			set afterIdx to item 1 of afterRow
			if not (my bringIntoView(els, afterIdx, songIdx, slf, scriptDir, procName)) then return "ADDED|The item \"" & my shortText(afterName) & "\" and the song's row do not fit on the playlist panel's screen together, so it was not moved."
			set songFrame to my frameOf(item songIdx of els)
			set afterFrame to my frameOf(item afterIdx of els)
			-- Already right after it: nothing to drag.
			set gap to (item 2 of songFrame) - ((item 2 of afterFrame) + (item 4 of afterFrame))
			if gap < (item 4 of afterFrame) then return "ADDED"
			set fromX to (item 1 of songFrame) + 10
			set fromY to (item 2 of songFrame) + ((item 4 of songFrame) div 2)
			set toY to (item 2 of afterFrame) + (item 4 of afterFrame) + 4
			if not (my pointInside(fromX, fromY, slf)) or not (my pointInside(fromX, toY, slf)) then return "ADDED|The drag's places are not inside the visible playlist panel, so the song was not moved."
			my assertFront(procName)
			return "DRAG|" & fromX & "|" & fromY & "|" & fromX & "|" & toY
		on error msg
			-- Out of time after the song was seen in the playlist: it is in; only its place was not worked out.
			if msg starts with "SLOW|" and (moveOnly or verified) then return "ADDED|The song was added, but ProPresenter's screen was too slow to work out its place."
			if moveOnly or verified then return "ADDED|The song was added, but its place could not be worked out: " & my shortText(msg)
			error msg
		end try
	on error msg
		try
			if menuMayBeOpen then my closeOpenMenu(procName)
		end try
		-- Out of time (checkTime): the menu is closed above, and the answer says where the run was, so the caller can say it too.
		if msg starts with "SLOW|" then return "ERR|slow|" & (text 6 thru -1 of msg)
		return "ERR|" & stepName & "|" & msg
	end try
end run
