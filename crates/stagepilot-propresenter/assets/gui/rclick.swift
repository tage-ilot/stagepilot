// ProPresenter Link: one RIGHT click at the screen position given as two numbers (x y), the way a mouse does.
// Run as `xcrun swift rclick.swift X Y`. It right-clicks once and prints "rclicked X Y". Nothing else.
import Foundation
import CoreGraphics

let args = CommandLine.arguments
guard args.count == 3, let x = Double(args[1]), let y = Double(args[2]), x >= 0, y >= 0, x < 20000, y < 20000 else {
    print("usage: rclick.swift X Y")
    exit(2)
}
let point = CGPoint(x: x, y: y)
CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .right)?.post(tap: .cghidEventTap)
usleep(200_000)
for kind in [CGEventType.rightMouseDown, CGEventType.rightMouseUp] {
    CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point, mouseButton: .right)?.post(tap: .cghidEventTap)
    usleep(80_000)
}
print("rclicked", x, y)
