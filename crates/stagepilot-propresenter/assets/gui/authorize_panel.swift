// ProPresenter Link: is ProPresenter's "Unable to authorize the presentation ..." panel open in its main window, and, when asked, press
// its one Retry button.
// It presses NOTHING but that button, through macOS's Accessibility API (AXPress on the very element that was just read): no key, no
// typing, no mouse, no screen position. Continue in that panel can spend a MultiTracks credit: with a Continue anywhere in the window
// nothing is pressed at all.
// Run as `xcrun swift authorize_panel.swift look|press WINDOW SENTENCE RETRY CONTINUE`. Every name comes from StagePilot (one place, see
// `link/screen.rs`), because they are not known from the real app yet.
// Prints one line: `NONE` (the sentence is not on screen), `RETRY` (the panel with one Retry and no Continue), `LICENCE` (there is a
// Continue), `UNCLEAR` (the sentence is there and the panel is not as expected), `PRESSED`, or `ERR|why`. Only `PRESSED` pressed something.
import AppKit
import ApplicationServices

guard AXIsProcessTrusted() else {
    print("ERR|not trusted")
    exit(3)
}
let args = Array(CommandLine.arguments.dropFirst())
guard args.count == 5, args[0] == "look" || args[0] == "press", !args.dropFirst().contains("") else {
    print("ERR|usage: authorize_panel.swift look|press WINDOW SENTENCE RETRY CONTINUE")
    exit(2)
}
let (mode, windowName, sentence, retryName, continueName) = (args[0], args[1], args[2], args[3], args[4])

func value(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var out: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &out) == .success ? out : nil
}

func text(_ element: AXUIElement, _ name: String) -> String {
    return value(element, name) as? String ?? ""
}

/// Every text an element shows, each on one line with single spaces.
func texts(_ element: AXUIElement) -> [String] {
    return [kAXTitleAttribute, kAXValueAttribute, kAXDescriptionAttribute].map {
        text(element, $0).split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
    }
}

func isButton(_ element: AXUIElement) -> Bool {
    let role = text(element, kAXRoleAttribute)
    return role.hasSuffix("Button") || role == "AXLink"
}

/// Exactly this name, in the same case, and no other name beside it.
func isRetry(_ element: AXUIElement) -> Bool {
    let names = [text(element, kAXTitleAttribute), text(element, kAXDescriptionAttribute)].filter { !$0.isEmpty }
    return text(element, kAXRoleAttribute) == kAXButtonRole && !names.isEmpty && names.allSatisfy { $0 == retryName }
}

/// Anything that could be a Continue: a button or link that starts with the word, in any case, or any element that shows just the word.
func isContinue(_ element: AXUIElement) -> Bool {
    let word = continueName.lowercased()
    let button = isButton(element)
    return texts(element).contains { $0.lowercased() == word || (button && $0.lowercased().hasPrefix(word)) }
}

struct Node {
    let element: AXUIElement
    let parent: Int
}

/// The whole window, each element with its parent's place (the window is at 0). `nil`: too much to read all of it.
func read(_ window: AXUIElement) -> [Node]? {
    var nodes = [Node(element: window, parent: -1)]
    var at = 0
    while at < nodes.count {
        for child in value(nodes[at].element, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
            nodes.append(Node(element: child, parent: at))
        }
        if nodes.count > 20000 { return nil }
        at += 1
    }
    return nodes
}

enum Seen {
    case absent, licence, unclear
    case retry(AXUIElement)
}

func look(_ window: AXUIElement) -> Seen {
    guard let nodes = read(window) else { return .unclear }
    let said = nodes.indices.dropFirst().filter { n in texts(nodes[n].element).contains { $0.contains(sentence) } }
    if said.isEmpty { return .absent }
    if nodes.contains(where: { isContinue($0.element) }) { return .licence }
    func isIn(_ place: Int, _ panel: Int) -> Bool {
        var at = place
        while at > panel { at = nodes[at].parent }
        return at == panel
    }
    let retries = nodes.indices.filter { isRetry(nodes[$0].element) }
    // The panel: the smallest part of the window, never the window itself, that holds the sentence and a Retry. A message has a few parts;
    // something bigger is no panel, and a Retry in it may be anybody's.
    for start in said.reversed() {
        var panel = nodes[start].parent
        while panel > 0 {
            let inside = retries.filter { isIn($0, panel) }
            if inside.count > 1 { return .unclear }
            if let only = inside.first {
                let button = nodes[only].element
                guard nodes.indices.filter({ isIn($0, panel) }).count <= 60 else { return .unclear }
                return value(button, kAXEnabledAttribute) as? Bool == true ? .retry(button) : .unclear
            }
            panel = nodes[panel].parent
        }
    }
    return .unclear
}

let running = NSWorkspace.shared.runningApplications.filter { $0.localizedName == "ProPresenter" }
guard running.count == 1 else {
    print("ERR|ProPresenter is not running once")
    exit(4)
}
let app = AXUIElementCreateApplication(running[0].processIdentifier)
AXUIElementSetMessagingTimeout(app, 5)
let windows = value(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
let mains = windows.filter { text($0, kAXTitleAttribute) == windowName && text($0, kAXSubroleAttribute) == kAXStandardWindowSubrole }
guard mains.count == 1 else {
    print("ERR|the main window is not open once")
    exit(5)
}

switch look(mains[0]) {
case .absent: print("NONE")
case .licence: print("LICENCE")
case .unclear: print("UNCLEAR")
case .retry(let button):
    if mode == "look" {
        print("RETRY")
        break
    }
    // A dialog of its own is something else that waits for a person.
    let dialogs = windows.filter { [kAXDialogSubrole, kAXSystemDialogSubrole].contains(text($0, kAXSubroleAttribute)) }
    guard dialogs.isEmpty else {
        print("UNCLEAR")
        break
    }
    // Read once more right before the press: the panel may have changed while the window was read.
    guard isRetry(button) else {
        print("UNCLEAR")
        break
    }
    print(AXUIElementPerformAction(button, kAXPressAction as CFString) == .success ? "PRESSED" : "ERR|the Retry button could not be pressed")
}
