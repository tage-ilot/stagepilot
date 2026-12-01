-- ProPresenter Link: add ONE song to a playlist through ProPresenter's own screen, the way a person does it: right-click the song's row
-- in the library list, choose Add to > the playlist (ProPresenter puts it at the END of the playlist), then say where the song's row
-- must be dragged so that it sits right after the item it belongs after. It is only used for a copy that ProPresenter lists but has
-- not opened, which its API refuses in a playlist.
-- Arguments: 1 the library (it is already selected on screen), 2 the song's row (the file's name without .pro), 3 the playlist's name,
-- 4 the playlist's place among the playlists from 0, 5 how many playlists ProPresenter lists, 6 the item the song goes right after
-- ("" leaves it at the end). Values are only ever compared with what is on screen, never typed.
-- It touches only: the menu entry Window > ProPresenter (only when ProPresenter's main window is closed), the one row named like the song (a right-click menu on it), that menu's Add to entry and ONE entry of its submenu.
-- It presses Escape to close that menu at an unexpected thing. It types nothing else and clicks nothing else.
-- The mouse drag itself is made by drag.swift (a real mouse event), from the two points this script prints.
-- Prints ADDED (the song is in the playlist, nothing to drag), ADDED|<why it could not be moved> (the playlist is read back by the
-- caller), DRAG|x1|y1|x2|y2 (drag the song's row from the first point to the second) or ERR|<step>|<reason> (nothing was added).
-- The Add to entries have no names on ProPresenter 19.0.1: when they have none, the entry at the playlist's place is used, and only
-- when the menu has exactly as many entries as there are playlists. Any other count stops here with nothing added.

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

-- Every row element of the main window whose text is exactly `wanted`: a list of {index into els, x, y, width, height}.
on rowsNamed(els, wanted)
	set found to {}
	tell application "System Events"
		repeat with idx from 1 to (count of els)
			try
				set e to item idx of els
				set r to role of e
				if r is "AXStaticText" or r is "AXTextField" then
					if my sameText(my textOf(e), wanted) then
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

-- Closes a right-click menu that is still open (Escape, at most three times, only while ProPresenter is the front app).
on closeMenus(procName)
	repeat 3 times
		try
			my assertFront(procName)
			tell application "System Events" to key code 53
			delay 0.3
		end try
	end repeat
end closeMenus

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

-- ProPresenter's main window can be closed while the program runs (only a dialog is left): Window > ProPresenter opens it again.
on ensureMainWindow(procName)
	tell application "System Events"
		tell process procName
			if exists window "ProPresenter" then return
			set frontmost to true
			try
				click menu item "ProPresenter" of menu "Window" of menu bar 1
			on error
				error "ProPresenter's main window is closed and the Window menu could not open it."
			end try
		end tell
	end tell
	repeat 20 times
		tell application "System Events" to set isOpen to (exists window "ProPresenter" of process procName)
		if isOpen then return
		delay 0.25
	end repeat
	error "ProPresenter's main window did not open."
end ensureMainWindow

on run argv
	set procName to "ProPresenter"
	set stepName to "start"
	try
		if (count of argv) is not 6 then error "The script needs the library, the song, the playlist, its place, how many playlists there are and the item to go after."
		set libraryName to item 1 of argv
		set itemName to item 2 of argv
		set playlistName to item 3 of argv
		set playlistIndex to (item 4 of argv) as integer
		set playlistCount to (item 5 of argv) as integer
		set afterName to item 6 of argv
		if itemName is "" or playlistName is "" then error "The song or the playlist has no name."
		if playlistIndex < 0 or playlistCount < 1 or playlistIndex >= playlistCount then error "The playlist's place is not valid."

		set stepName to "find ProPresenter"
		tell application "System Events"
			if not (exists process procName) then error "ProPresenter is not running."
		end tell
		set stepName to "open the main window"
		my ensureMainWindow(procName)
		my assertFront(procName)

		set stepName to "find the song's row"
		tell application "System Events"
			tell process procName
				set w to window "ProPresenter"
				-- The window's elements are read once into a list and taken one by one (see select_library.applescript).
				set els to entire contents of w
			end tell
		end tell
		set libraryRows to my rowsNamed(els, itemName)
		if (count of libraryRows) is 0 then error "The song's row \"" & my shortText(itemName) & "\" is not in the list on screen. Select the library " & libraryName & " in ProPresenter."
		if (count of libraryRows) is not 1 then error "There are " & (count of libraryRows) & " rows named \"" & my shortText(itemName) & "\" on screen, so the right one cannot be told."
		set libraryRow to item 1 of libraryRows

		set stepName to "open the row's menu"
		my assertFront(procName)
		set theMenu to missing value
		tell application "System Events"
			tell process procName
				set target to item (item 1 of libraryRow) of els
				-- The menu opens on the text element itself or on the row that holds it.
				try
					perform action "AXShowMenu" of target
					delay 0.7
					set theMenu to menu 1 of target
					set menuSize to count of menu items of theMenu
				on error
					set theMenu to missing value
				end try
				if theMenu is missing value then
					try
						set holder to value of attribute "AXParent" of target
						perform action "AXShowMenu" of holder
						delay 0.7
						set theMenu to menu 1 of holder
						set menuSize to count of menu items of theMenu
					on error
						set theMenu to missing value
					end try
				end if
			end tell
		end tell
		if theMenu is missing value then error "The right-click menu of the song's row did not open."

		set stepName to "choose Add to"
		my assertFront(procName)
		set addItem to missing value
		tell application "System Events"
			tell process procName
				repeat with k from 1 to (count of menu items of theMenu)
					try
						if ((title of menu item k of theMenu) as text) starts with "Add to" then
							set addItem to menu item k of theMenu
							exit repeat
						end if
					end try
				end repeat
			end tell
		end tell
		if addItem is missing value then error "The row's menu has no Add to entry (it has:" & my titlesOf(theMenu) & ")."
		set subMenu to missing value
		tell application "System Events"
			tell process procName
				try
					click addItem
					delay 0.7
					set subMenu to menu 1 of addItem
					set subSize to count of menu items of subMenu
				on error
					set subMenu to missing value
				end try
			end tell
		end tell
		if subMenu is missing value then error "The Add to entry did not open its list of playlists."

		set stepName to "choose the playlist"
		my assertFront(procName)
		set chosen to 0
		set nameCount to 0
		set nameHits to 0
		tell application "System Events"
			tell process procName
				repeat with k from 1 to subSize
					try
						set tt to (title of menu item k of subMenu) as text
						if tt is not "" and tt is not "missing value" then
							set nameCount to nameCount + 1
							if my sameText(tt, playlistName) then
								set nameHits to nameHits + 1
								set chosen to k
							end if
						end if
					end try
				end repeat
			end tell
		end tell
		if nameCount > 0 then
			-- The entries have names: only the one named like the playlist, and only when exactly one is.
			if nameHits is not 1 then error "The Add to list has " & nameHits & " entries named \"" & my shortText(playlistName) & "\" (it has:" & my titlesOf(subMenu) & ")."
		else
			-- No names: by place, and only when the list is exactly as long as the playlists are many.
			if subSize is not playlistCount then error "The Add to list has " & subSize & " entries but ProPresenter lists " & playlistCount & " playlists, so the playlist cannot be told from its place."
			set chosen to playlistIndex + 1
		end if
		tell application "System Events"
			tell process procName
				click menu item chosen of subMenu
			end tell
		end tell
		delay 1.2

		-- From here on the song IS in the playlist: nothing below is an error, it only says why it was not moved.
		set stepName to "find the song in the playlist"
		try
			tell application "System Events"
				tell process procName
					set els to entire contents of window "ProPresenter"
				end tell
			end tell
			set seen to my rowsNamed(els, itemName)
			set playlistRow to missing value
			repeat with r in seen
				set dx to (item 2 of r) - (item 2 of libraryRow)
				set dy to (item 3 of r) - (item 3 of libraryRow)
				if dx < 0 then set dx to -dx
				if dy < 0 then set dy to -dy
				if dx > 4 or dy > 4 then set playlistRow to contents of r
			end repeat
			if afterName is "" then return "ADDED"
			if playlistRow is missing value then return "ADDED|The song's row is not in the playlist panel on screen, so it was not moved."
			set candidates to my rowsNamed(els, afterName)
			set afterRow to missing value
			repeat with c in candidates
				set cx to (item 2 of c) - (item 2 of playlistRow)
				if cx < 0 then set cx to -cx
				set aboveBy to (item 3 of playlistRow) - (item 3 of c)
				if cx <= 8 and aboveBy > 0 then
					if afterRow is missing value then
						set afterRow to contents of c
					else if (item 3 of c) > (item 3 of afterRow) then
						set afterRow to contents of c
					end if
				end if
			end repeat
			if afterRow is missing value then return "ADDED|The item \"" & my shortText(afterName) & "\" is not above the song in the playlist panel, so it was not moved."
			-- Already right after it: nothing to drag.
			set gap to (item 3 of playlistRow) - ((item 3 of afterRow) + (item 5 of afterRow))
			if gap < (item 5 of afterRow) then return "ADDED"
			my assertFront(procName)
			set fromX to (item 2 of playlistRow) + 10
			set fromY to (item 3 of playlistRow) + ((item 5 of playlistRow) div 2)
			set toY to (item 3 of afterRow) + (item 5 of afterRow) + 2
			return "DRAG|" & fromX & "|" & fromY & "|" & fromX & "|" & toY
		on error msg
			return "ADDED|The song was added, but its place could not be worked out: " & my shortText(msg)
		end try
	on error msg
		try
			my closeMenus(procName)
		end try
		return "ERR|" & stepName & "|" & msg
	end try
end run
