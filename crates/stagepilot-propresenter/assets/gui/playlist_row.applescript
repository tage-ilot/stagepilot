-- ProPresenter Link: change ONE row of a playlist through ProPresenter's own screen, WITHOUT a key: move it (drag), remove it (the row's
-- right-click menu, entry deleteMenuAction:) or choose its arrangement (the menu's Arrangement submenu). It only uses the mouse
-- (rclick.swift, click.swift, scroll.swift, drag.swift beside it) and the Accessibility action AXPress on one menu entry, so it can run while
-- a video, a slide or props are live: nothing here shows, triggers or clears anything.
-- Arguments: 1 the mode (move, remove or arrange), 2 the playlist's name, 3 the row's place (from 0), 4 the row's name, 5 EVERY row's name
-- of the playlist in order, one per line (what the API lists), 6 the folder of the screen programs, 7 move: the place (from 0) of the row to
-- go before or after / arrange: the arrangement's title / remove: empty, 8 move: that row's name / else empty, 9 move: before or after / else empty.
-- Rows are found by their place AND their name: the rows of the playlist panel on screen are read, sorted by height, and their names
-- must be exactly the names in argument 5, in that order (a name that is there twice is told apart by its place). When they are not, the
-- script stops and nothing was done. A row's text is its name or `<name> - [ <arrangement> ]`.
-- A menu entry is chosen by its AXIdentifier (deleteMenuAction:) or by its title inside a named submenu (Arrangement), never by counting
-- and never with a key. An entry that is not there, is disabled or is there twice is an error that says so, and the menu is closed only
-- by AXCancel on the menu itself. This script sends no key at all, not even Escape: something may be live.
-- Prints OK (a remove or arrange entry was pressed; the caller reads the playlist back, which is the only proof), DRAG|x1|y1|x2|y2 (drag the
-- row from the first point to the second), ERR|slow|<where it was> (the script stopped itself after slowAfter seconds) or
-- ERR|<step>|<reason> (nothing was changed, unless the step says a menu entry was pressed).

-- The script gives up after this many seconds (StagePilot waits 300 s for it, so the answer still arrives and a menu can be closed).
property slowAfter : 240
-- When the run started, and where it is now in words (only for the ERR|slow answer; never a name from the screen).
property startedAt : missing value
property reached : "starting"
-- The first AXMenu element found by findMenu: where the open context menu was (see menuIsOpen).
property knownMenu : missing value
-- The folder of the small screen programs (find_rows.swift and the mouse programs).
property programFolder : ""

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
-- compares it exactly. In `lists` mode it says which scroll area holds each row title, which a raw search cannot replace.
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
				if what is "lists" then
					set AppleScript's text item delimiters to ","
					set end of places to text items of (item n of parts)
					set AppleScript's text item delimiters to oldDelims
				else
					set end of places to (item n of parts) as integer
				end if
			end repeat
			return places
		end if
	end try
	set AppleScript's text item delimiters to oldDelims
	if what is "lists" then error "Could not read the scroll areas and row titles, so nothing was done."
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

-- Closes the context menu that is still open: AXCancel on the menu itself, at most three times. Never a key: a menu that stays open is
-- harmless, an Escape that reaches ProPresenter is not.
on closeOpenMenu(procName)
	repeat 3 times
		try
			if not (my rememberedMenuIsOpen()) then return
			set theMenu to my knownMenu
			tell application "System Events" to perform action "AXCancel" of theMenu
		end try
		delay 0.4
	end repeat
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
-- not empty), searched from place `fromAt` on. An error that says what was there when it is not there, is there twice or is disabled.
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

-- Sorts a list of {index, x, y, width, height, which} by its y (item 3), lowest number first.
on sortByY(rowList)
	set n to count of rowList
	repeat with i from 1 to (n - 1)
		repeat with j from 1 to (n - i)
			if (item 3 of (item j of rowList)) > (item 3 of (item (j + 1) of rowList)) then
				set tmp to item j of rowList
				set item j of rowList to item (j + 1) of rowList
				set item (j + 1) of rowList to tmp
			end if
		end repeat
	end repeat
	return rowList
end sortByY

-- The names in the list, each once, in the order they first appear.
on distinctNames(allNames)
	set out to {}
	repeat with nm in allNames
		set seenAlready to false
		repeat with o in out
			if my sameText((contents of o), (contents of nm)) then set seenAlready to true
		end repeat
		if not seenAlready then set end of out to (contents of nm)
	end repeat
	return out
end distinctNames

-- `places` is one AXScrollArea and its leftmost title per row, including rows outside the visible frame.
-- Reread those elements: a title that is unknown (or matches two expected names) invalidates the list.
on rowsInList(els, places, uniqueNames)
	set out to {}
	tell application "System Events"
		repeat with n from 2 to (count of places)
			my checkTime()
			set idx to (item n of places) as integer
			set e to item idx of els
			set r to role of e
			if r is not "AXStaticText" and r is not "AXTextField" then return {}
			set shown to my textOf(e)
			set whichName to 0
			repeat with k from 1 to (count of uniqueNames)
				if my nameMatches(shown, item k of uniqueNames) then
					if whichName is not 0 then return {}
					set whichName to k
				end if
			end repeat
			if whichName is 0 then return {}
			set p to position of e
			set end of out to {idx, (item 1 of p), (item 2 of p), 0, 0, whichName}
		end repeat
	end tell
	return my sortByY(out)
end rowsInList

-- Whether the sorted rows are, name by name, exactly the expected names in order.
on sameRows(sortedRows, uniqueNames, expected)
	if (count of sortedRows) is not (count of expected) then return false
	repeat with n from 1 to (count of expected)
		set nameNo to item 6 of (item n of sortedRows)
		if not (my sameText((item nameNo of uniqueNames), (item n of expected))) then return false
	end repeat
	return true
end sameRows

on run argv
	set procName to "ProPresenter"
	set stepName to "start"
	set menuMayBeOpen to false
	set my startedAt to (current date)
	set my reached to "starting"
	set my knownMenu to missing value
	try
		if (count of argv) is not 9 then error "The script needs the mode, the playlist, the row's place and name, every row's name, the folder of the screen programs and three more values for a move or an arrangement."
		set mode to item 1 of argv
		set playlistName to item 2 of argv
		set rowPlace to (item 3 of argv) as integer
		set rowName to item 4 of argv
		set oldDelims to AppleScript's text item delimiters
		set AppleScript's text item delimiters to linefeed
		set expected to text items of (item 5 of argv)
		set AppleScript's text item delimiters to oldDelims
		set scriptDir to item 6 of argv
		set my programFolder to scriptDir
		set extra1 to item 7 of argv
		set extraName to item 8 of argv
		set extraSide to item 9 of argv
		if mode is not "move" and mode is not "remove" and mode is not "arrange" then error "The mode is not move, remove or arrange."
		if playlistName is "" or rowName is "" then error "The playlist or the row has no name."
		if rowPlace < 0 or rowPlace >= (count of expected) then error "The row's place is not in the playlist."
		if not (my sameText((item (rowPlace + 1) of expected), rowName)) then error "The row's name is not the name at its place."
		set targetPlace to -1
		if mode is "move" then
			set targetPlace to extra1 as integer
			if targetPlace < 0 or targetPlace >= (count of expected) then error "The place to move to is not in the playlist."
			if not (my sameText((item (targetPlace + 1) of expected), extraName)) then error "The name of the row to move to is not the name at its place."
			if extraSide is not "before" and extraSide is not "after" then error "The row must go before or after the other row."
			if targetPlace is rowPlace then error "A row cannot be moved to itself."
		else if mode is "arrange" then
			if extra1 is "" then error "The arrangement has no title."
		end if

		set stepName to "find ProPresenter"
		tell application "System Events"
			if not (exists process procName) then error "ProPresenter is not running."
		end tell
		set stepName to "open the main window"
		my ensureMainWindow(procName)
		my assertFront(procName)

		-- The playlist's row in the sidebar is clicked ONCE (a click only selects; nothing is shown or triggered), so the panel below
		-- it shows this playlist.
		set stepName to "find the playlist"
		set my reached to "looking at the window for the playlist's row (nothing was pressed yet)"
		tell application "System Events"
			tell process procName
				set els to entire contents of window "ProPresenter"
			end tell
		end tell
		set plRows to item 1 of (my rowsNamedMany(els, {playlistName}))
		if (count of plRows) is not 1 then error "The playlist \"" & my shortText(playlistName) & "\" is not exactly once in the sidebar, so it could not be looked at."
		set plIdx to item 1 of (item 1 of plRows)
		set plf to my listFrameOf(els, plIdx)
		set my reached to "scrolling the playlist's row into view (nothing was pressed yet)"
		if not (my bringIntoView(els, plIdx, plIdx, plf, scriptDir, procName)) then error "The playlist \"" & my shortText(playlistName) & "\" is not on screen (its list shows only part of the playlists and the row could not be scrolled into view), so it was not clicked."
		if not (my nameMatches(my textOf(item plIdx of els), playlistName)) then error "The playlist's row changed while the list was scrolled, so it was not clicked."
		set plPoint to my clickPoint(my frameOf(item plIdx of els))
		if not (my pointInside((item 1 of plPoint), (item 2 of plPoint), plf)) then error "The playlist's row is not inside the visible list, so it was not clicked."
		set stepName to "select the playlist"
		my assertFront(procName)
		my checkTime()
		do shell script "/usr/bin/xcrun swift " & quoted form of (scriptDir & "click.swift") & " " & (item 1 of plPoint) & " " & (item 2 of plPoint)
		delay 1.5

		-- The rows of the playlist panel: read ONCE, then checked against the names the API gave.
		set stepName to "check the rows on screen"
		set my reached to "reading the playlist panel (nothing was pressed yet)"
		my assertFront(procName)
		tell application "System Events"
			tell process procName
				set els to entire contents of window "ProPresenter"
			end tell
		end tell
		set uniqueNames to my distinctNames(expected)
		set screenLists to my placesToLook(els, "lists", {})
		set goodFrames to {}
		set goodRows to {}
		repeat with theList in screenLists
			set places to contents of theList
			-- The count includes the scroll area itself. A candidate of another length needn't be read by System Events.
			if (count of places) is ((count of expected) + 1) then
				try
					set areaElement to item ((item 1 of places) as integer) of els
					tell application "System Events" to set areaRole to role of areaElement
					if areaRole is not "AXScrollArea" then error "The screen changed while reading its rows."
					set sortedRows to my rowsInList(els, places, uniqueNames)
					if my sameRows(sortedRows, uniqueNames, expected) then
						set end of goodFrames to my frameOf(areaElement)
						set end of goodRows to sortedRows
					end if
				on error msg
					if msg starts with "SLOW|" then error msg
				end try
			end if
		end repeat
		if (count of goodRows) is not 1 then error "The rows of the playlist on screen are not the playlist's rows in order (" & (count of goodRows) & " lists of rows on screen fit, " & (count of expected) & " rows were expected), so nothing was done."
		set lf to item 1 of goodFrames
		set dx to (item 1 of lf) - (item 1 of plf)
		if dx < -2 or dx > 2 or (item 2 of lf) < ((item 2 of plf) + (item 4 of plf)) then error "The rows are not in the playlist panel below the sidebar, so nothing was done."
		set rowsOnScreen to item 1 of goodRows
		set theRowIdx to item 1 of (item (rowPlace + 1) of rowsOnScreen)
		if (my listFrameOf(els, theRowIdx)) is not lf then error "The row is no longer in the playlist panel, so nothing was done."

		if mode is "move" then
			set stepName to "work out the drag"
			-- The row the dragged row is dropped next to: the drop is on the line between two rows, below the row it goes after (before the
			-- first row: at its upper edge).
			set anchorPlace to targetPlace
			if extraSide is "before" and targetPlace > 0 then set anchorPlace to targetPlace - 1
			if anchorPlace is rowPlace then error "The row is already where it should go."
			set anchorIdx to item 1 of (item (anchorPlace + 1) of rowsOnScreen)
		if (my listFrameOf(els, anchorIdx)) is not lf then error "The row to move next to is no longer in the playlist panel, so nothing was done."
			set topIdx to theRowIdx
			set bottomIdx to anchorIdx
			if anchorPlace < rowPlace then
				set topIdx to anchorIdx
				set bottomIdx to theRowIdx
			end if
			set my reached to "scrolling the rows into view (nothing was pressed yet)"
			if not (my bringIntoView(els, topIdx, bottomIdx, lf, scriptDir, procName)) then error "FIT: the row and the row it goes next to do not fit on the playlist panel's screen together, so it was not moved."
			if not (my nameMatches(my textOf(item theRowIdx of els), rowName)) then error "The row changed while the list was scrolled, so nothing was done."
			set rowFrame to my frameOf(item theRowIdx of els)
			set anchorFrame to my frameOf(item anchorIdx of els)
			set fromX to (item 1 of rowFrame) + 10
			set fromY to (item 2 of rowFrame) + ((item 4 of rowFrame) div 2)
			if extraSide is "before" and targetPlace is 0 then
				set toY to (item 2 of anchorFrame) + 2
			else
				set toY to (item 2 of anchorFrame) + (item 4 of anchorFrame) + 4
			end if
			if not (my pointInside(fromX, fromY, lf)) or not (my pointInside(fromX, toY, lf)) then error "The drag's places are not inside the visible playlist panel, so nothing was moved."
			my assertFront(procName)
			return "DRAG|" & fromX & "|" & fromY & "|" & fromX & "|" & toY
		end if

		-- remove and arrange: the row's own right-click menu
		set stepName to "scroll the row into view"
		set my reached to "scrolling the row into view (nothing was pressed yet)"
		if not (my bringIntoView(els, theRowIdx, theRowIdx, lf, scriptDir, procName)) then error "The row \"" & my shortText(rowName) & "\" was not on screen (the playlist panel shows only part of the playlist and the row could not be scrolled into view), so nothing was pressed."
		if not (my nameMatches(my textOf(item theRowIdx of els), rowName)) then error "The row \"" & my shortText(rowName) & "\" changed while the list was scrolled, so nothing was pressed."
		set stepName to "open the row's menu"
		my assertFront(procName)
		set rowPoint to my clickPoint(my frameOf(item theRowIdx of els))
		if not (my pointInside((item 1 of rowPoint), (item 2 of rowPoint), lf)) then error "The row is not inside the visible list, so it was not clicked and nothing was pressed."
		my checkTime()
		set my reached to "right-clicking the row (menu level 1)"
		set menuMayBeOpen to true
		do shell script "/usr/bin/xcrun swift " & quoted form of (scriptDir & "rclick.swift") & " " & (item 1 of rowPoint) & " " & (item 2 of rowPoint)
		delay 0.9
		my assertFront(procName)
		if not (my menuIsOpen(procName)) then error "The row's right-click menu did not open, so nothing was pressed."
		set theMenu to my knownMenu

		if mode is "remove" then
			set stepName to "choose Delete in the row's menu"
			set my reached to "looking for the delete entry of the row's menu (nothing was deleted yet)"
			set entryAt to my findEntry(theMenu, "deleteMenuAction:", "", 1, "deleteMenuAction:", true)
			my checkTime()
			set stepName to "press Delete (the row may be gone)"
			set my reached to "pressing the delete entry (the row may be gone)"
			my pressEntry(theMenu, entryAt)
			set menuMayBeOpen to false
			delay 1.0
		else
			set stepName to "choose Arrangement in the row's menu"
			set my reached to "looking for the Arrangement entry of the row's menu (nothing was changed yet)"
			set entryAt to my findEntry(theMenu, "", "Arrangement", 1, "Arrangement", true)
			my checkTime()
			my pressEntry(theMenu, entryAt)
			delay 0.8
			set stepName to "choose the arrangement"
			set my reached to "looking for the arrangement in the Arrangement list (nothing was changed yet)"
			set subMenu to my submenuOf(theMenu, entryAt)
			set arrAt to my findEntry(subMenu, "", extra1, 1, "\"" & my shortText(extra1) & "\" in the Arrangement list", true)
			my checkTime()
			set stepName to "press the arrangement (it may be set)"
			set my reached to "pressing the arrangement (it may be set)"
			my pressEntry(subMenu, arrAt)
			set menuMayBeOpen to false
			delay 1.0
		end if
		-- The menu closes itself when an entry is pressed; when it is still open, it is closed by AXCancel (never blindly).
		if my rememberedMenuIsOpen() then my closeOpenMenu(procName)
		return "OK"
	on error msg
		try
			if menuMayBeOpen then my closeOpenMenu(procName)
		end try
		-- Out of time (checkTime): the menu is closed above, and the answer says where the run was, so the caller can say it too.
		if msg starts with "SLOW|" then return "ERR|slow|" & (text 6 thru -1 of msg)
		return "ERR|" & stepName & "|" & msg
	end try
end run
