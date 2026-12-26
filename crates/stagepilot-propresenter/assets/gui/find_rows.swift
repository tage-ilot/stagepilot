// ProPresenter Link: say WHERE in ProPresenter's main window some texts (or an open menu) are, by reading the window through macOS's
// Accessibility API directly. It only reads: it presses, clicks, types and changes nothing.
// Why: System Events answers one question about one element in about 0.1 s. With a library of 272 songs open the window has about
// 1480 elements, so one look took 150 s and more and the add gave up after 240 s (measured on the iMac). This reads all of it in about 3 s.
// Run as `xcrun swift find_rows.swift rows NAME...` or `xcrun swift find_rows.swift menu`.
// Prints one line: the number of elements in the window, then the places (from 1) of the elements to look at, e.g. `1482|37|412`.
// The places count the window's elements depth first, the parent before its children: the order of AppleScript's `entire contents`.
// `rows`: every text whose value is a NAME or starts with it (more than the caller wants: the caller compares each one exactly).
// `menu`: the first open menu. The caller uses the places only when the number of elements is the number it counted itself, and
// reads each of those elements again before it does anything with it.
import AppKit
import ApplicationServices

guard AXIsProcessTrusted() else {
    print("not trusted")
    exit(3)
}
let args = Array(CommandLine.arguments.dropFirst())
guard let mode = args.first, (mode == "rows" && args.count > 1) || (mode == "menu" && args.count == 1) else {
    print("usage: find_rows.swift rows NAME... | menu")
    exit(2)
}
let names = args.dropFirst().map { $0.lowercased() }

func value(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var out: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &out) == .success ? out : nil
}

let running = NSWorkspace.shared.runningApplications.filter { $0.localizedName == "ProPresenter" }
guard running.count == 1 else {
    print("ProPresenter is not running once")
    exit(4)
}
let app = AXUIElementCreateApplication(running[0].processIdentifier)
AXUIElementSetMessagingTimeout(app, 5)
let windows = (value(app, kAXWindowsAttribute) as? [AXUIElement] ?? []).filter {
    value($0, kAXTitleAttribute) as? String == "ProPresenter"
}
guard windows.count == 1 else {
    print("the main window is not open once")
    exit(5)
}

var count = 0
var places: [Int] = []
func walk(_ element: AXUIElement) {
    for child in value(element, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
        count += 1
        let role = value(child, kAXRoleAttribute) as? String ?? ""
        if mode == "menu" {
            if role == kAXMenuRole && places.isEmpty { places.append(count) }
        } else if role == kAXStaticTextRole || role == kAXTextFieldRole {
            let text = (value(child, kAXValueAttribute) as? String ?? "").lowercased()
            if names.contains(where: { text.hasPrefix($0) }) { places.append(count) }
        }
        walk(child)
    }
}
walk(windows[0])
print(([count] + places).map(String.init).joined(separator: "|"))
