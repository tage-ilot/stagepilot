-- ProPresenter Link: can this program control other programs on screen (macOS Accessibility)?
-- Two harmless questions to System Events, nothing is changed. The first (counting programs) only needs Automation; the second
-- (reading a menu bar item of the Finder) needs Accessibility, and is the one macOS refuses after an update when the old grant no
-- longer matches the app's signature while the switch in System Settings still looks on.
-- Prints OK|<n>, ERR|automation|<reason>, ERR|accessibility|<reason> or ERR|check|<reason>.
on run argv
	set stepName to "check"
	try
		tell application "System Events" to set n to count of processes
		set stepName to "accessibility"
		tell application "System Events"
			if not (exists process "Finder") then error "The Finder is not running." number -128
			tell process "Finder" to set firstItem to name of menu bar item 1 of menu bar 1
		end tell
		return "OK|" & n
	on error msg number code
		if code is -1743 then return "ERR|automation|" & msg
		if code is -25211 or msg contains "assistive" then return "ERR|accessibility|" & msg
		return "ERR|check|" & msg
	end try
end run
