// ProPresenter Link: one turn of the mouse wheel over a list, the way a mouse does it (BUILD-22D).
// A list in ProPresenter shows only part of its rows; the others are still in the screen tree but below its edge, where a click lands on
// another panel. AppleScript cannot scroll them into view (AXScrollToVisible is not supported on these rows); a real wheel event does.
// Run as `xcrun swift scroll.swift X Y LINES`. It moves the pointer to the screen point (X, Y), turns the wheel by LINES lines
// (a negative number moves the rows up; about 22 points a line; 1 to 30 either way) and prints "scrolled X Y LINES". Nothing else:
// it does not click and presses no key.
import Foundation
import CoreGraphics
import ApplicationServices

// macOS may not trust this app any more after an update (the switch in System Settings still looks on): then no event lands.
guard AXIsProcessTrusted() else {
    print("not trusted")
    exit(3)
}
let args = CommandLine.arguments
guard args.count == 4, let x = Double(args[1]), let y = Double(args[2]), let lines = Int32(args[3]),
      x >= 0, y >= 0, x < 20000, y < 20000, lines != 0, lines >= -30, lines <= 30 else {
    print("usage: scroll.swift X Y LINES")
    exit(2)
}
CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?.post(tap: .cghidEventTap)
usleep(150_000)
CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: lines, wheel2: 0, wheel3: 0)?.post(tap: .cghidEventTap)
usleep(200_000)
print("scrolled", x, y, lines)
