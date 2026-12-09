-- ProPresenter Link: select ONE song's row in a playlist with ONE single left click.
-- It only selects: it never double-clicks, never presses Return or Space and never types, so nothing is shown on the outputs and
-- nothing is triggered. The caller checks that the click took (GET /v1/playlist/focused) and only runs this while nothing is live.
-- Arguments: 1 the playlist's name, 2 the song's row in that playlist (the file's name without .pro), 3 the folder of the screen
-- programs (click.swift sits there). Values are only ever compared with what is on screen, never typed.
-- It touches only: the menu entry Window > ProPresenter (only when ProPresenter's main window is closed), the playlist's row in the
-- sidebar (ONE click to establish the right list) and the one row named like the song (ONE click).
-- It presses Escape once, and only to close the Window menu if that menu was left open by a step that failed.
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
on rowsNamed(els, wanted)
	set found to {}
	tell application "System Events"
		repeat with idx from 1 to (count of els)
			try
				set e to item idx of els
				set r to role of e
				if r is "AXStaticText" or r is "AXTextField" then
					if my nameMatches(my textOf(e), wanted) then
						set p to position of e
						set s to size of e
						set end of found to {idx, (item 1 of p), (item 2 of p), (item 1 of s), (item 2 of s)}
					end if
				end if
			end try
		end repeat
	end tell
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

-- The cleanup every error exit runs: the Window menu is closed when a failed step left it open. Nothing else was opened.
on cleanUp(procName, menuTouched)
	if menuTouched is not true then return
	try
		my assertFront(procName)
		tell application "System Events" to key code 53
		delay 0.3
	end try
end cleanUp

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
	set menuTouched to false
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
		set menuTouched to true
		my ensureMainWindow(procName)
		set menuTouched to false
		my assertMainWindow(procName)

		-- Establish the playlist first: the same name could still be in the library or a different playlist.
		set stepName to "find the playlist"
		set els to my windowElements(procName)
		set plRows to my rowsNamed(els, playlistName)
		if (count of plRows) is not 1 then error "The playlist \"" & my shortText(playlistName) & "\" is not exactly once on screen."
		set pr to item 1 of plRows
		set stepName to "select the playlist"
		my assertMainWindow(procName)
		my clickAt(scriptDir, (item 2 of pr) + ((item 4 of pr) div 2), (item 3 of pr) + ((item 5 of pr) div 2))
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

		set stepName to "click the song's row"
		my assertMainWindow(procName)
		set cx to (item 2 of theRow) + ((item 4 of theRow) div 2)
		set cy to (item 3 of theRow) + ((item 5 of theRow) div 2)
		my clickAt(scriptDir, cx, cy)
		delay 0.4
		return "SELECTED|" & cx & "|" & cy
	on error msg
		try
			my cleanUp(procName, menuTouched)
		end try
		return "ERR|" & stepName & "|" & msg
	end try
end run
