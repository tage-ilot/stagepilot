// ProPresenter Link: drag with the left mouse button from one screen point to another, the way a hand does: press at the first
// point, move in 25 small steps over about 0.8 seconds, release at the second. Used to move a playlist row.
// Run as `xcrun swift drag.swift X1 Y1 X2 Y2`. It drags once and prints "dragged X1 Y1 X2 Y2 dropped X Y": X Y is where the pointer
// was a moment after the button was released (BUILD-20), so the caller can say where the drop happened. That the events were posted
// proves nothing about where the row ended up: only the playlist read back says it.
import Foundation
import CoreGraphics
import ApplicationServices

// macOS may not trust this app any more after an update (the switch in System Settings still looks on): then no event lands.
guard AXIsProcessTrusted() else {
    print("not trusted")
    exit(3)
}
let args = CommandLine.arguments
guard args.count == 5,
      let x1 = Double(args[1]), let y1 = Double(args[2]), let x2 = Double(args[3]), let y2 = Double(args[4]),
      [x1, y1, x2, y2].allSatisfy({ $0 >= 0 && $0 < 20000 }) else {
    print("usage: drag.swift X1 Y1 X2 Y2")
    exit(2)
}
func post(_ type: CGEventType, _ x: Double, _ y: Double) {
    CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?.post(tap: .cghidEventTap)
}
post(.mouseMoved, x1, y1)
usleep(250_000)
post(.leftMouseDown, x1, y1)
usleep(200_000)
let steps = 25
for step in 1...steps {
    let t = Double(step) / Double(steps)
    post(.leftMouseDragged, x1 + (x2 - x1) * t, y1 + (y2 - y1) * t)
    usleep(32_000)
}
usleep(250_000)
post(.leftMouseUp, x2, y2)
usleep(150_000)
let here = CGEvent(source: nil)?.location ?? CGPoint(x: -1, y: -1)
print("dragged", x1, y1, x2, y2, "dropped", Int(here.x.rounded()), Int(here.y.rounded()))
