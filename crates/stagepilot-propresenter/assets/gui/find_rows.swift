// ProPresenter Link: say WHERE in ProPresenter's main window row titles (or an open menu) are, using macOS Accessibility directly.
// It only reads. System Events takes about 0.1 s per element question; a big library took over 150 s, versus about 3 s for the AX walk.
// Output starts with the window's element count, then pipe-delimited places (from 1), depth first, matching `entire contents`.
// `rows NAME...`: title places matching the names (prefix shortlist, rechecked by the caller).
// `panel LEFT TOP_LIMIT NAME...`: same, in the one scrolling list aligned below the sidebar.
// `lists`: one field per scroll area, `areaIndex,rowIndex,...`, including titles that don't match any expected name.
// `menu`: first open menu. The callers only use places if their element count agrees.

// Screen-independent rule, also exercised with a fake screen. Pick the leftmost text BEFORE matching any name:
// otherwise an unrelated row's library label could stand in for a missing title.
struct RowTitle {
    let index: Int
    let area: Int
    let x: Double
    let y: Double
    let text: String
}

// Rows are 24 points apart. A title and its label may differ by a fraction of a point, so texts this close share a row.
let sameRowWithin = 8.0

func rowTitles(_ texts: [RowTitle]) -> [Int: [RowTitle]] {
    Dictionary(grouping: texts, by: \.area).mapValues { inArea in
        var rows: [[RowTitle]] = []
        for text in inArea.sorted(by: { ($0.y, $0.x, $0.index) < ($1.y, $1.x, $1.index) }) {
            if let top = rows.last?.first, text.y - top.y < sameRowWithin {
                rows[rows.count - 1].append(text)
            } else {
                rows.append([text])
            }
        }
        return rows.compactMap { onRow in onRow.min { ($0.x, $0.index) < ($1.x, $1.index) } }
    }
}

import AppKit
import ApplicationServices

guard AXIsProcessTrusted() else {
    print("not trusted")
    exit(3)
}
let args = Array(CommandLine.arguments.dropFirst())
guard let mode = args.first, (mode == "rows" && args.count > 1) || (mode == "panel" && args.count > 3)
    || ((mode == "menu" || mode == "lists") && args.count == 1) else { exit(2) }
let panelLeft = mode == "panel" ? Double(args[1]) : nil
let panelTopLimit = mode == "panel" ? Double(args[2]) : nil
if mode == "panel" && (panelLeft == nil || panelTopLimit == nil) { exit(2) }
let names = args.dropFirst(mode == "panel" ? 3 : 1).map { $0.lowercased() }

func value(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var out: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &out) == .success ? out : nil
}

func position(_ element: AXUIElement) -> CGPoint? {
    guard let raw = value(element, kAXPositionAttribute), CFGetTypeID(raw) == AXValueGetTypeID() else { return nil }
    var p = CGPoint.zero
    guard AXValueGetValue(raw as! AXValue, .cgPoint, &p), p.x.isFinite, p.y.isFinite else { return nil }
    return p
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
var texts: [RowTitle] = []
var panels: [Int] = []
func walk(_ element: AXUIElement, area: Int? = nil) {
    for child in value(element, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
        count += 1
        let role = value(child, kAXRoleAttribute) as? String ?? ""
        var childArea = area
        if mode == "menu" {
            if role == kAXMenuRole && places.isEmpty { places.append(count) }
        } else if role == kAXScrollAreaRole {
            childArea = count
            if let left = panelLeft, let top = panelTopLimit, let p = position(child), abs(p.x - left) <= 2, p.y >= top {
                panels.append(count)
            }
        } else if let area, (mode != "panel" || panels.contains(area)),
                  role == kAXStaticTextRole || role == kAXTextFieldRole,
                  let text = value(child, kAXValueAttribute) as? String, !text.isEmpty, let p = position(child) {
            texts.append(RowTitle(index: count, area: area, x: p.x, y: p.y, text: text))
        }
        walk(child, area: childArea)
    }
}
walk(windows[0])
if mode == "menu" {
    print(([count] + places).map(String.init).joined(separator: "|"))
} else {
    let byArea = rowTitles(texts)
    if mode == "lists" {
        let groups = byArea.keys.sorted().map { area in
            ([area] + (byArea[area] ?? []).map(\.index)).map(String.init).joined(separator: ",")
        }
        print(([String(count)] + groups).joined(separator: "|"))
    } else {
        if mode == "panel" && panels.count != 1 { exit(6) }
        places = byArea.values.flatMap { $0 }.filter { row in
            names.contains { row.text.lowercased().hasPrefix($0) }
        }.map(\.index).sorted()
        print(([count] + places).map(String.init).joined(separator: "|"))
    }
}
