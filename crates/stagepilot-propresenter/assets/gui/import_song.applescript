-- ProPresenter Link: import ONE song through ProPresenter's own Search (MultiTracks source) on screen.
-- Arguments: 1 the song's MultiTracks number (digits only), 2 the name to give the song (no dots), 3 the playlist
-- to add it to ("" for none), 4 the song's title as Playback has it ("" or missing: not checked), 5 Playback's lines per
-- slide for the song (1, 2 or 4; "" or missing: 1). The values are only ever typed into ProPresenter's own fields.
-- It touches only: the menu entry Window > ProPresenter (only when ProPresenter's main window is closed), the Search button, the Search panel (its MultiTracks choice, its text field, its one result row,
-- its close button) and the Import dialog (Name, Library (set to Songs), Playlist, Lines Per Slide, Import, Cancel). Nothing else.
-- At any unexpected thing it stops, presses Cancel on an Import dialog if one is open, closes the Search panel
-- and prints ERR|<step>|<reason> (every error exit goes through the one handler at the end of `run`, which closes the panel first; when it
-- cannot be closed the reason says so). On success it prints OK|<name>.pro once the Import dialog has gone.
-- ProPresenter is made the front app (and waited for, up to about 3 s) before anything is clicked or typed, also when its main window
-- already exists: its Search panel only appears while it is the active app. The Search button toggles the panel, so it is pressed once;
-- when no panel appears, the front state and the floating windows are checked before it is pressed one more time.
-- Nothing is typed blind: before EVERY keystroke the script checks that ProPresenter is the front app and that the
-- field meant to receive it has the keyboard (assertFocus); after typing it reads the field back and it must hold exactly
-- what was typed (the song number; the name), the Import dialog's other text fields must still hold what they held before
-- and its Library must still read Songs. Any mismatch stops with ERR (Cancel is pressed if the Import dialog is open,
-- the Search panel is closed) and nothing more is typed or pressed. At most 40 characters of what a field held are printed.

on nameOf(e)
	set t to ""
	tell application "System Events"
		try
			set v to (title of e) as text
			if v is not "" and v is not "missing value" then set t to t & "|" & v
		end try
		try
			set v to (description of e) as text
			if v is not "" and v is not "missing value" and v is not "text" and v is not "button" then set t to t & "|" & v
		end try
		try
			set v to (name of e) as text
			if v is not "" and v is not "missing value" then set t to t & "|" & v
		end try
		try
			set v to (value of e) as text
			if v is not "" and v is not "missing value" then set t to t & "|" & v
		end try
	end tell
	return t
end nameOf

-- The label of a field or pop-up: the static text on the same row, to its left (ProPresenter 19.0.1 gives its fields no name).
on labelOf(e, els)
	set best to ""
	set bestX to -1
	tell application "System Events"
		try
			set p to position of e
			set ex to item 1 of p
			set ey to item 2 of p
			repeat with o in els
				try
					if (role of o) is "AXStaticText" then
						set q to position of o
						set dy to (item 2 of q) - ey
						if dy < 0 then set dy to -dy
						if dy <= 12 and (item 1 of q) < ex and (item 1 of q) > bestX then
							set best to (value of o) as text
							set bestX to item 1 of q
						end if
					end if
				end try
			end repeat
		end try
	end tell
	return best
end labelOf

-- The text of a field (its value), "" when it has none.
on textOf(e)
	try
		tell application "System Events" to set v to value of e
		if v is missing value then return ""
		return v as text
	on error
		return ""
	end try
end textOf

-- Exactly the same text: letters in the same case (AppleScript compares without case unless told to).
on sameText(a, b)
	considering case
		return ((a as text) is equal to (b as text))
	end considering
end sameText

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

-- Before every keystroke: ProPresenter is the front app and `target` is the element that has the keyboard. Else an error,
-- so nothing is typed anywhere.
on assertFocus(procName, target, what)
	set isFront to false
	set hasFocus to false
	tell application "System Events"
		try
			set isFront to (frontmost of process procName)
		end try
		try
			set hasFocus to (focused of target)
		end try
	end tell
	if isFront is not true then error "ProPresenter is not the front app, so nothing was typed."
	if hasFocus is not true then error "The " & what & " does not have the keyboard, so nothing was typed."
end assertFocus

-- After typing the name: the name field holds exactly the name, the other text fields hold what they held before, and the
-- Library still reads Songs.
on verifyDialog(textFields, heldBefore, nameIndex, songName, libraryPopup)
	set held to my textOf(item nameIndex of textFields)
	if not my sameText(held, songName) then error "The Name field held \"" & my shortText(held) & "\" instead of the name. Nothing was imported."
	repeat with i from 1 to (count of textFields)
		if i is not nameIndex then
			set nowHeld to my textOf(item i of textFields)
			if not my sameText(nowHeld, item i of heldBefore) then error "Another field of the Import dialog changed to \"" & my shortText(nowHeld) & "\". Nothing was imported."
		end if
	end repeat
	if not my sameText(my textOf(libraryPopup), "Songs") then error "The Import dialog's Library no longer reads Songs. Nothing was imported."
end verifyDialog

on findWindow(procName, wantedSubrole)
	tell application "System Events"
		tell process procName
			repeat with w in windows
				try
					if subrole of w is wantedSubrole then return w
				end try
			end repeat
		end tell
	end tell
	return missing value
end findWindow

on waitForWindow(procName, wantedSubrole, waitSecs)
	repeat (waitSecs * 4) times
		set w to my findWindow(procName, wantedSubrole)
		if w is not missing value then return w
		delay 0.25
	end repeat
	return missing value
end waitForWindow

on resultTable(fw)
	tell application "System Events"
		try
			return table 1 of scroll area 1 of group 3 of group 1 of fw
		end try
		set els to entire contents of fw
		repeat with idx from 1 to (count of els)
			set e to item idx of els
			try
				if role of e is "AXTable" then return e
			end try
		end repeat
	end tell
	return missing value
end resultTable

-- All the text shown in the Search panel (title and "artist • album" of each result row, and the Import hint), joined.
on resultTexts(fw)
	set out to ""
	tell application "System Events"
		try
			set els to entire contents of fw
			repeat with k from 1 to (count of els)
				try
					set o to item k of els
					if (role of o) is "AXStaticText" then set out to out & " / " & ((value of o) as text)
				end try
			end repeat
		end try
	end tell
	return out
end resultTexts

-- Presses Cancel on an Import dialog if one is open and makes sure the Search panel is closed, whatever stopped the script (also a
-- refused title: the panel is never left open, because the Search button TOGGLES it and the next run would then close it). The
-- panel is closed by its own close button, else by the toolbar's Search button (the one that opened it), else by a button of the
-- panel that says Close; nothing is typed. Returns true when no Search panel is left.
on closeEverything(procName)
	tell application "System Events"
		tell process procName
			set dlg to my findWindow(procName, "AXDialog")
			if dlg is not missing value then
				try
					click button "Cancel" of dlg
					delay 0.5
				end try
			end if
		end tell
	end tell
	repeat with attempt from 1 to 3
		set fw to my findWindow(procName, "AXFloatingWindow")
		if fw is missing value then return true
		-- A click on the panel's buttons only lands while ProPresenter is the active app (best effort: the panel is closed when it can be).
		try
			my bringToFront(procName)
		end try
		tell application "System Events"
			tell process procName
				if attempt is 1 then
					try
						repeat with b in (buttons of fw)
							if subrole of b is "AXCloseButton" then
								click b
								exit repeat
							end if
						end repeat
					end try
				else if attempt is 2 then
					try
						click button "Search" of toolbar 1 of window "ProPresenter"
					end try
				else
					try
						repeat with b in (buttons of fw)
							if ((title of b as text) is "Close" or (description of b as text) is "Close") then
								click b
								exit repeat
							end if
						end repeat
					end try
				end if
			end tell
		end tell
		delay 0.6
	end repeat
	return (my findWindow(procName, "AXFloatingWindow") is missing value)
end closeEverything

-- ProPresenter is the front app (else the error of bringToFront, or the "not in front" one below).
on isFrontApp(procName)
	tell application "System Events"
		try
			return ((frontmost of process procName) is true)
		end try
	end tell
	return false
end isFrontApp

on countWindows(procName, wantedSubrole)
	set n to 0
	tell application "System Events"
		tell process procName
			repeat with w in windows
				try
					if subrole of w is wantedSubrole then set n to n + 1
				end try
			end repeat
		end tell
	end tell
	return n
end countWindows

-- ONE press of the toolbar's Search button (ProPresenter is made the front app first: the panel only appears while it is the
-- active one). true when the button was found and pressed.
on pressSearch(procName)
	my bringToFront(procName)
	tell application "System Events"
		tell process procName
			try
				click button "Search" of toolbar 1 of window "ProPresenter"
				return true
			end try
			try
				set els to entire contents of window "ProPresenter"
				repeat with idx from 1 to (count of els)
					set e to item idx of els
					try
						if role of e is "AXButton" and ((title of e as text) is "Search" or (description of e as text) is "Search") then
							click e
							return true
						end if
					end try
				end repeat
			end try
		end tell
	end tell
	return false
end pressSearch

-- The Search panel (an AXFloatingWindow), opened with the toolbar's Search button. The button TOGGLES the panel and macOS shows
-- the panel only while ProPresenter is the active app, so a second press is never made blindly: when no panel appeared, the front
-- state is read again and the floating windows are counted first (a panel that came late is used as it is), and only then is the
-- button pressed once more. A panel is never left open here: the caller's handler closes it (closeEverything presses the button
-- only when a floating window exists). The words say "ProPresenter was not in front" when that is what happened.
on openSearchPanel(procName)
	-- A panel that is already open is used as it is (a press would close it).
	set alreadyOpen to (my findWindow(procName, "AXFloatingWindow") is not missing value)
	if alreadyOpen then return my findWindow(procName, "AXFloatingWindow")
	set wasNotFront to false
	if not (my pressSearch(procName)) then error "The Search button was not found."
	set fw to my waitForWindow(procName, "AXFloatingWindow", 6)
	if fw is not missing value then return fw
	-- Nothing appeared: front state first, then the count, then (only when there is still none) one more press.
	if not (my isFrontApp(procName)) then set wasNotFront to true
	my bringToFront(procName)
	if (my countWindows(procName, "AXFloatingWindow")) is 0 then
		if not (my pressSearch(procName)) then error "The Search button was not found."
		set fw to my waitForWindow(procName, "AXFloatingWindow", 6)
		if fw is not missing value then return fw
		if not (my isFrontApp(procName)) then set wasNotFront to true
	else
		set fw to my findWindow(procName, "AXFloatingWindow")
		if fw is not missing value then return fw
	end if
	if wasNotFront then error "The Search panel did not open because ProPresenter was not in front."
	error "The Search panel did not open."
end openSearchPanel

-- The Import dialog's Lines Per Slide slider reads exactly `wantN` (1, 2 or 4).
on sliderIs(sl, wantN)
	try
		tell application "System Events" to set v to value of sl
		if v is missing value then return false
		return ((v as real) is equal to (wantN as real))
	on error
		return false
	end try
end sliderIs

-- Sets the slider: its value first, then its own increment / decrement steps; an error when it will not read `wantN`.
on setSlider(sl, wantN)
	if my sliderIs(sl, wantN) then return
	try
		tell application "System Events" to set value of sl to (wantN as real)
	end try
	delay 0.4
	if my sliderIs(sl, wantN) then return
	repeat 4 times
		set cur to 0
		try
			tell application "System Events" to set cur to (value of sl) as real
		end try
		try
			tell application "System Events"
				if cur < wantN then
					perform action "AXIncrement" of sl
				else
					perform action "AXDecrement" of sl
				end if
			end tell
		end try
		delay 0.4
		if my sliderIs(sl, wantN) then return
	end repeat
	error "The Lines Per Slide could not be set to " & wantN & ". Nothing was imported."
end setSlider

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
		if (count of argv) < 3 or (count of argv) > 5 then error "The script needs the song number, the name and the playlist (and the song's title and the lines per slide)."
		set expectTitle to ""
		if (count of argv) >= 4 then set expectTitle to item 4 of argv
		set wantLines to 1
		if (count of argv) is 5 and (item 5 of argv) is not "" then
			if (item 5 of argv) is "1" or (item 5 of argv) is "2" or (item 5 of argv) is "4" then
				set wantLines to (item 5 of argv) as integer
			else
				error "The lines per slide must be 1, 2 or 4."
			end if
		end if
		set songId to item 1 of argv
		set songName to item 2 of argv
		set playlistName to item 3 of argv
		if songId is "" or songId contains " " then error "The song number is not valid."
		repeat with ch in (characters of songId)
			if "0123456789" does not contain (ch as text) then error "The song number is not valid."
		end repeat
		if songName is "" or songName contains "." then error "The song name is not valid."

		set stepName to "find ProPresenter"
		tell application "System Events"
			if not (exists process procName) then error "ProPresenter is not running."
		end tell

		set stepName to "open the main window"
		my ensureMainWindow(procName)

		set stepName to "open the Search panel"
		set fw to my openSearchPanel(procName)

		set stepName to "choose the MultiTracks source"
		tell application "System Events"
			tell process procName
				set chosen to false
				set els to entire contents of fw
				repeat with idx from 1 to (count of els)
					set e to item idx of els
					try
						set r to role of e
						set n to my nameOf(e)
						if n contains "MultiTracks" then
							if r is "AXRadioButton" or r is "AXButton" or r is "AXMenuItem" or r is "AXTab" then
								click e
								set chosen to true
								exit repeat
							else if r is "AXPopUpButton" then
								if (value of e as text) contains "MultiTracks" then
									set chosen to true
								end if
								exit repeat
							end if
						end if
					end try
				end repeat
				if not chosen then
					-- ProPresenter 19.0.1: the three sources (Library, SongSelect, MultiTracks) are unnamed radio-like check boxes; MultiTracks is the last.
					set els to entire contents of fw
					set cbIdx to {}
					repeat with idx from 1 to (count of els)
						try
							if role of (item idx of els) is "AXCheckBox" then set end of cbIdx to idx
						end try
					end repeat
					if (count of cbIdx) is 3 then
						set lastBox to item (item 3 of cbIdx) of els
						if (value of lastBox) is not 1 then
							click lastBox
							delay 0.5
						end if
						if (value of lastBox) is 1 then set chosen to true
					end if
				end if
				if not chosen then
					set els to entire contents of fw
					repeat with idx from 1 to (count of els)
						set e to item idx of els
						try
							if role of e is "AXPopUpButton" then
								click e
								delay 0.4
								click (first menu item of menu 1 of e whose name contains "MultiTracks")
								set chosen to true
								exit repeat
							end if
						end try
					end repeat
				end if
				if not chosen then error "The MultiTracks source was not found in the Search panel."
			end tell
		end tell
		delay 0.4

		set stepName to "type the song number"
		tell application "System Events"
			tell process procName
				set field to missing value
				set els to entire contents of fw
				repeat with idx from 1 to (count of els)
					set e to item idx of els
					try
						if role of e is "AXTextField" or role of e is "AXSearchField" or role of e is "AXComboBox" then
							set field to e
							exit repeat
						end if
					end try
				end repeat
				if field is missing value then error "The Search panel has no text field."
				set focused of field to true
				delay 0.3
				my assertFocus(procName, field, "Search field")
				keystroke "a" using command down
				my assertFocus(procName, field, "Search field")
				-- One digit at a time: typed all at once, ProPresenter can search for the number WITHOUT its last digit and show that
				-- song (the field then reads right while the list belongs to another number).
				repeat with ch in (characters of songId)
					my assertFocus(procName, field, "Search field")
					keystroke (ch as text)
					delay 0.35
				end repeat
				delay 0.3
				set held to my textOf(field)
				if not my sameText(held, songId) then error "The Search field held \"" & my shortText(held) & "\" instead of the song number. Nothing else was typed or pressed."
			end tell
		end tell

		set stepName to "read the search result"
		-- ProPresenter searches while the number is being typed: a short prefix can show ONE other song for a moment. Wait until the
		-- results have settled for the whole number (several seconds, then the same count for 6 looks in a row).
		delay 3
		set rowCount to 0
		set stable to 0
		repeat 40 times
			delay 0.6
			set t to my resultTable(fw)
			if t is not missing value then
				tell application "System Events" to set n to count of (rows of t)
				if n is rowCount and n > 0 then
					set stable to stable + 1
				else
					set stable to 0
				end if
				set rowCount to n
				if stable >= 6 then exit repeat
			end if
		end repeat
		if rowCount is 0 then error "The search found no song with this number."
		if rowCount is not 1 then error "The search found " & rowCount & " songs for this number, not exactly one."

		set stepName to "check the search result"
		-- ProPresenter can show the result of the number typed one digit earlier (answers arrive out of order): the one row must be
		-- the song asked for. When the title is known and not shown, the last digit is typed again and the list read again.
		if expectTitle is not "" then
			repeat 3 times
				if (my resultTexts(fw)) contains expectTitle then exit repeat
				tell application "System Events"
					tell process procName
						my assertFocus(procName, field, "Search field")
						key code 51
						delay 1.2
						my assertFocus(procName, field, "Search field")
						keystroke (last character of songId)
					end tell
				end tell
				delay 4
			end repeat
			if not ((my resultTexts(fw)) contains expectTitle) then error "The search shows another song (" & my shortText(my resultTexts(fw)) & "), not \"" & expectTitle & "\". Nothing was imported."
		end if

		set stepName to "open the Import dialog"
		tell application "System Events"
			tell process procName
				-- ProPresenter 19.0.1 keeps the keyboard in the Search field: Down moves to the one result, Return opens its Import dialog.
				delay 0.3
				my assertFocus(procName, field, "Search field")
				key code 125
				delay 0.5
				my assertFocus(procName, field, "Search field")
				key code 36
			end tell
		end tell
		set dlg to my waitForWindow(procName, "AXDialog", 8)
		if dlg is missing value then error "The Import dialog did not open."

		set stepName to "fill in the Import dialog"
		tell application "System Events"
			tell process procName
				set nameField to missing value
				set firstField to missing value
				set libraryPopup to missing value
				set playlistPopup to missing value
				set lineSlider to missing value
				set sliderCount to 0
				set textFields to {}
				set nameIndex to 0
				set els to entire contents of dlg
				repeat with idx from 1 to (count of els)
					set e to item idx of els
					try
						set r to role of e
						set n to my labelOf(e, els)
						if r is "AXTextField" then
							set end of textFields to e
							if firstField is missing value then set firstField to e
							if nameField is missing value and (n is "Name") then
								set nameField to e
								set nameIndex to count of textFields
							end if
						else if r is "AXPopUpButton" then
							if libraryPopup is missing value and (n is "Library") then set libraryPopup to e
							if playlistPopup is missing value and (n is "Playlist") then set playlistPopup to e
						else if r is "AXSlider" then
							set sliderCount to sliderCount + 1
							if lineSlider is missing value then set lineSlider to e
						end if
					end try
				end repeat
				if nameField is missing value then
					set nameField to firstField
					set nameIndex to 1
				end if
				if nameField is missing value then error "The Import dialog has no Name field."
				if libraryPopup is missing value then error "The Import dialog has no Library choice."
				if (value of libraryPopup as text) is not "Songs" then
					-- ProPresenter remembers the last Library chosen; StagePilot imports into Songs and copies from there.
					click libraryPopup
					delay 0.5
					click (first menu item of menu 1 of libraryPopup whose name is "Songs")
					delay 0.5
				end if
				if (value of libraryPopup as text) is not "Songs" then error "The Import dialog's Library is not Songs."
				-- What every text field holds before anything is typed.
				set heldBefore to {}
				repeat with f in textFields
					set end of heldBefore to my textOf(f)
				end repeat
				set focused of nameField to true
				delay 0.3
				my assertFocus(procName, nameField, "Name field")
				keystroke "a" using command down
				my assertFocus(procName, nameField, "Name field")
				keystroke songName
				delay 0.3
				my verifyDialog(textFields, heldBefore, nameIndex, songName, libraryPopup)
				if playlistName is not "" then
					if playlistPopup is missing value then error "The Import dialog has no Playlist choice."
					click playlistPopup
					delay 0.5
					click (first menu item of menu 1 of playlistPopup whose name is playlistName)
					delay 0.4
				else if playlistPopup is not missing value then
					try
						if (value of playlistPopup as text) is not "None" then
							click playlistPopup
							delay 0.5
							click (first menu item of menu 1 of playlistPopup whose name is "None")
							delay 0.4
						end if
					end try
				end if
				-- Lines Per Slide: Playback's, so the file's slides are numbered as Playback's cues are (1 when it is not known).
				-- ProPresenter may remember the last value, so 1 is set too.
				if lineSlider is not missing value then
					if sliderCount is not 1 then error "The Import dialog has more than one slider, so the Lines Per Slide cannot be told apart. Nothing was imported."
					my setSlider(lineSlider, wantLines)
				else if wantLines is not 1 then
					error "The Import dialog has no Lines Per Slide slider. Nothing was imported."
				end if
			end tell
		end tell

		set stepName to "press Import"
		tell application "System Events"
			tell process procName
				-- Once more, after the Playlist choice: what is about to be imported is what was asked for.
				my verifyDialog(textFields, heldBefore, nameIndex, songName, libraryPopup)
				if lineSlider is not missing value then
					if not my sliderIs(lineSlider, wantLines) then error "The Lines Per Slide no longer reads " & wantLines & ". Nothing was imported."
				end if
				click button "Import" of dlg
			end tell
		end tell

		set stepName to "wait for the import to finish"
		repeat 120 times
			delay 0.25
			if my findWindow(procName, "AXDialog") is missing value then exit repeat
		end repeat
		if my findWindow(procName, "AXDialog") is not missing value then error "The Import dialog stayed open."

		set stepName to "close the Search panel"
		my closeEverything(procName)
		return "OK|" & songName & ".pro"
	on error msg
		set closed to false
		try
			set closed to my closeEverything(procName)
		end try
		if not closed then set msg to msg & " The Search panel could not be closed: close it in ProPresenter before the next import."
		return "ERR|" & stepName & "|" & msg
	end try
end run
