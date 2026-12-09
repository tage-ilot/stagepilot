-- ProPresenter Link: find the row of one library in ProPresenter's library list (the left side of its main window)
-- and say where it is on screen. When ProPresenter's main window is closed it opens it with Window > ProPresenter first. Otherwise it clicks nothing itself: the program that runs it clicks that spot once with a real
-- mouse event (click.swift), because AppleScript's own `click at` did not land on this list.
-- Argument 1: the library's name. Prints FOUND|x|y (the middle of the row's name), or ERR|<step>|<reason>.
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
	set stepName to "start"
	try
		set target to item 1 of argv
		set stepName to "find ProPresenter"
		tell application "System Events"
			if not (exists process "ProPresenter") then error "ProPresenter is not running."
		end tell
		set stepName to "open the main window"
		my ensureMainWindow("ProPresenter")
		tell application "System Events"
			tell process "ProPresenter"
				set stepName to "find the library row"
				set w to window "ProPresenter"
				-- The window's elements are read ONCE into a list and then taken one by one: looping over `entire contents` itself hands
				-- out references that macOS cannot resolve later ("Can't make item N ... into type specifier"). ProPresenter 19 shows the
				-- library names as text fields (AXTextField), older ones as plain text (AXStaticText): both are accepted.
				set els to entire contents of w
				repeat with idx from 1 to (count of els)
					set e to item idx of els
					try
						set r to role of e
						if (r is "AXStaticText" or r is "AXTextField") and (value of e as text) is target then
							set p to position of e
							set s to size of e
							set cx to (item 1 of p) + (item 1 of s) / 2
							set cy to (item 2 of p) + (item 2 of s) / 2
							return "FOUND|" & (round cx) & "|" & (round cy)
						end if
					end try
				end repeat
			end tell
		end tell
		error "The library " & target & " is not in ProPresenter's list."
	on error msg
		return "ERR|" & stepName & "|" & msg
	end try
end run
