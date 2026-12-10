-- ProPresenter Link: select ONE song's row in a playlist with ONE single left click.
-- It only selects: it never double-clicks, never presses Return or Space, never presses any key and never types, so nothing is shown
-- on the outputs and nothing is triggered. The caller checks that the click took (GET /v1/playlist/focused) and only runs this while
-- nothing is live.
-- Arguments: 1 the playlist's name, 2 the song's row in that playlist (the file's name without .pro), 3 the folder of the screen
-- programs (click.swift and scroll.swift sit there). Values are only ever compared with what is on screen, never typed.
-- It touches only: the menu entry Window > ProPresenter (only when ProPresenter's main window is closed), the mouse wheel over the list
-- that holds a row it needs, the playlist's row in the sidebar (ONE click to establish the right list) and the one row named like the
-- song (ONE click).
-- BUILD-22D: a list shows only part of its rows; the others are still in the screen tree, below the list's edge, where a click lands on
-- another panel. Each row is scrolled fully into its list (scroll.swift, a real mouse wheel) and read again BEFORE it is clicked.
-- The click itself is made by click.swift (a real mouse event; AppleScript's own `click at` did not land on ProPresenter's lists).
-- Prints SELECTED|x|y (the one row was clicked once, at that point) or ERR|<step>|<reason> (nothing was selected).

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

-- Before every click: ProPresenter is the front app. Else an error, so nothing is done anywhere else.
on assertFront(procName)
	set isFront to false
	tell application "System Events"
		try
			set isFront to (frontmost of process procName)
		end try
	end tell
	if isFront is not true then error "ProPresenter is not the front app, so nothing was clicked."
end assertFront

-- Do not click through a dialog or sheet, or into a different window. A dialog may appear after selecting the playlist.
on assertNoDialog(procName)
	tell application "System Events"
		tell process procName
			repeat with w in windows
				set dialogRole to subrole of w
				if dialogRole is "AXDialog" or dialogRole is "AXSystemDialog" or (exists sheet 1 of w) then error "Close the open dialog in ProPresenter before selecting a song."
			end repeat
		end tell
	end tell
end assertNoDialog

-- The main window is found by what it is (the standard window named "ProPresenter"), never by being the `front window`: ProPresenter
-- can keep a stray invisible window (no name, no content, subrole AXUnknown) that System Events then reports as the front window.
-- ProPresenter itself must still be the front app (assertFront), and no window may be a dialog or sheet (assertNoDialog).
on assertMainWindow(procName)
	my assertFront(procName)
	my assertNoDialog(procName)
	tell application "System Events"
		if not (exists (first window of process procName whose name is "ProPresenter" and subrole is "AXStandardWindow")) then error "ProPresenter's main window was not found, so nothing was clicked."
	end tell
end assertMainWindow

-- A row whose text is the wanted name (as the library list also shows it, with " - [ library ]" after it).
on nameMatches(shown, wanted)
	if my sameText(shown, wanted) then return true
	considering case
		if shown starts with (wanted & " - [ ") then return true
	end considering
	return false
end nameMatches

-- Every row element of the main window whose text is exactly `wanted`: a list of {index into els, x, y, width, height}.
-- The role of every element of `els`, in order ("" for one that cannot be read). BUILD-23A: every System Events question costs about
-- 35 ms, so one question per element of a window with some hundreds of elements took tens of seconds, and a one-song add asked it
-- dozens of times (every key, every row search): that was the 2.5-5 minutes. System Events answers one question for a whole list at
-- once, so that is tried first; only when it does not return a list of the same length is every element asked, as before.
on rolesOf(els)
	set n to count of els
	try
		tell application "System Events" to set bulk to role of els
		if ((class of bulk) is list) and ((count of bulk) is n) then
			set out to {}
			repeat with idx from 1 to n
				try
					set end of out to ((item idx of bulk) as text)
				on error
					set end of out to ""
				end try
			end repeat
			return out
		end if
	end try
	set out to {}
	repeat with idx from 1 to n
		try
			tell application "System Events" to set r to role of (item idx of els)
			set end of out to (r as text)
		on error
			set end of out to ""
		end try
	end repeat
	return out
end rolesOf

-- The text of every element of `refs`, in order ("" for one that has none): one question for the whole list, else one per element.
on textsOf(refs)
	set n to count of refs
	try
		tell application "System Events" to set bulk to value of refs
		if ((class of bulk) is list) and ((count of bulk) is n) then
			set out to {}
			repeat with idx from 1 to n
				try
					set v to item idx of bulk
					if v is missing value then
						set end of out to ""
					else
						set end of out to (v as text)
					end if
				on error
					set end of out to ""
				end try
			end repeat
			return out
		end if
	end try
	set out to {}
	repeat with idx from 1 to n
		set end of out to my textOf(item idx of refs)
	end repeat
	return out
end textsOf

on rowsNamed(els, wanted)
	set found to {}
	-- Only the elements that can be a row are asked for their text and place (BUILD-23A).
	set rs to my rolesOf(els)
	set candIdx to {}
	set cands to {}
	repeat with idx from 1 to (count of rs)
		set r to item idx of rs
		if r is "AXStaticText" or r is "AXTextField" then
			set end of candIdx to idx
			set end of cands to (item idx of els)
		end if
	end repeat
	if (count of cands) is 0 then return found
	set texts to my textsOf(cands)
	repeat with k from 1 to (count of cands)
		if my nameMatches(item k of texts, wanted) then
			try
				set e to item k of cands
				tell application "System Events"
					set p to position of e
					set s to size of e
				end tell
				set end of found to {(item k of candIdx), (item 1 of p), (item 2 of p), (item 1 of s), (item 2 of s)}
			end try
		end if
	end repeat
	return found
end rowsNamed

-- The window's elements are read ONCE into a list and taken one by one (see select_library.applescript).
on windowElements(procName)
	tell application "System Events"
		tell process procName
			set els to entire contents of window "ProPresenter"
		end tell
	end tell
	return els
end windowElements

-- One left click at a point, made by click.swift (the folder it sits in comes from the caller).
on clickAt(scriptDir, x, y)
	do shell script "/usr/bin/xcrun swift " & quoted form of (scriptDir & "click.swift") & " " & x & " " & y
end clickAt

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
	if n > 12 then set n to 12
	if n < -12 then set n to -12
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
-- row) lie fully inside it, reading their places again after every turn. At most 10 turns. true when they are inside, else false.
on bringIntoView(els, idxTop, idxBottom, lf, scriptDir, procName)
	set margin to 3
	set listTop to item 2 of lf
	set listHeight to item 4 of lf
	if listHeight < 60 then return false
	repeat with attempt from 0 to 10
		set tf to my frameOf(item idxTop of els)
		set bf to my frameOf(item idxBottom of els)
		set spanTop to item 2 of tf
		set spanBottom to (item 2 of bf) + (item 4 of bf)
		if (spanBottom - spanTop) > (listHeight - 2 * margin) then return false
		if spanTop >= (listTop + margin) and spanBottom <= (listTop + listHeight - margin) then return true
		if attempt is 10 then return false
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
	try
		if (count of argv) is not 3 then error "The script needs the playlist, the song's row and the folder of the screen programs."
		set playlistName to item 1 of argv
		set itemName to item 2 of argv
		set scriptDir to item 3 of argv
		if itemName is "" or playlistName is "" then error "The song or the playlist has no name."

		set stepName to "find ProPresenter"
		tell application "System Events"
			if not (exists process procName) then error "ProPresenter is not running."
		end tell
		my bringToFront(procName)
		my assertFront(procName)
		my assertNoDialog(procName)
		set stepName to "open the main window"
		my ensureMainWindow(procName)
		my assertMainWindow(procName)

		-- Establish the playlist first: the same name could still be in the library or a different playlist.
		set stepName to "find the playlist"
		set els to my windowElements(procName)
		set plRows to my rowsNamed(els, playlistName)
		if (count of plRows) is not 1 then error "The playlist \"" & my shortText(playlistName) & "\" is not exactly once on screen."
		set plIdx to item 1 of (item 1 of plRows)
		-- The playlists' list shows only part of its rows: scroll the playlist's row fully into it and read its place again.
		set stepName to "scroll the playlist's row into view"
		set plf to my listFrameOf(els, plIdx)
		if not (my bringIntoView(els, plIdx, plIdx, plf, scriptDir, procName)) then error "The playlist \"" & my shortText(playlistName) & "\" is not on screen (its list shows only part of the playlists and the row could not be scrolled into view), so nothing was clicked."
		if not (my nameMatches(my textOf(item plIdx of els), playlistName)) then error "The playlist's row changed while the list was scrolled, so nothing was clicked."
		set plPoint to my clickPoint(my frameOf(item plIdx of els))
		if not (my pointInside((item 1 of plPoint), (item 2 of plPoint), plf)) then error "The playlist's row is not inside the visible list, so nothing was clicked."
		set stepName to "select the playlist"
		my assertMainWindow(procName)
		my clickAt(scriptDir, (item 1 of plPoint), (item 2 of plPoint))
		delay 1.5
		my assertMainWindow(procName)
		set stepName to "find the song's row"
		set els to my windowElements(procName)
		set seen to my rowsNamed(els, itemName)
		if (count of seen) is 0 then error "The song's row \"" & my shortText(itemName) & "\" is not in the playlist panel on screen."
		-- The row of the song in the playlist panel is the one lowest on screen (the same rule playlist_add.applescript uses).
		set theRow to missing value
		repeat with r in seen
			if theRow is missing value then
				set theRow to contents of r
			else if (item 3 of r) > (item 3 of theRow) then
				set theRow to contents of r
			end if
		end repeat
		-- A long playlist: the song's row may be below the list's edge. Scroll it fully in and read its place again.
		set stepName to "scroll the song's row into view"
		set songIdx to item 1 of theRow
		set slf to my listFrameOf(els, songIdx)
		if not (my bringIntoView(els, songIdx, songIdx, slf, scriptDir, procName)) then error "The song's row \"" & my shortText(itemName) & "\" is not on screen (the playlist panel shows only part of the playlist and the row could not be scrolled into view), so it was not clicked."
		if not (my nameMatches(my textOf(item songIdx of els), itemName)) then error "The song's row changed while the list was scrolled, so it was not clicked."
		set songPoint to my clickPoint(my frameOf(item songIdx of els))
		if not (my pointInside((item 1 of songPoint), (item 2 of songPoint), slf)) then error "The song's row is not inside the visible list, so it was not clicked."

		set stepName to "click the song's row"
		my assertMainWindow(procName)
		set cx to item 1 of songPoint
		set cy to item 2 of songPoint
		my clickAt(scriptDir, cx, cy)
		delay 0.4
		return "SELECTED|" & cx & "|" & cy
	on error msg
		return "ERR|" & stepName & "|" & msg
	end try
end run
