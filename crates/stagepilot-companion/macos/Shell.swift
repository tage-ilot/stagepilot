// StagePilot Companion: the app's main program. A small window and nothing else.
//
// It owns what only an app can own: the window, the "Start at login" choice and the real macOS Accessibility prompt. The engine
// (`Contents/Helpers/stagepilot-companion`, a Rust program) is started as this app's child, so macOS credits THIS app (bundle id
// org.stagepilot.companion) with whatever the engine's scripts control. The two talk in lines of JSON over the engine's
// stdin and stdout (see crates/stagepilot-companion/src/main.rs). The engine ends when this app ends.
//
// Built by scripts/build_companion.sh. Compiled only on a Mac; nothing in CI runs it.

import AppKit
import ApplicationServices
import ServiceManagement

// MARK: the engine

final class Engine {
    private let process = Process()
    private let toEngine = Pipe()
    private let fromEngine = Pipe()
    private var pending = Data()
    var onEvent: (([String: Any]) -> Void)?
    var onEnd: (() -> Void)?

    func start() throws {
        let engine = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/stagepilot-companion")
        process.executableURL = engine
        process.standardInput = toEngine
        process.standardOutput = fromEngine
        process.standardError = FileHandle.nullDevice
        fromEngine.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                return
            }
            DispatchQueue.main.async { self?.take(data) }
        }
        process.terminationHandler = { [weak self] _ in
            DispatchQueue.main.async { self?.onEnd?() }
        }
        try process.run()
    }

    private func take(_ data: Data) {
        pending.append(data)
        while let newline = pending.firstIndex(of: 0x0A) {
            let line = pending.subdata(in: pending.startIndex..<newline)
            pending.removeSubrange(pending.startIndex...newline)
            if let object = try? JSONSerialization.jsonObject(with: line) as? [String: Any] {
                onEvent?(object)
            }
        }
    }

    func send(_ command: String) {
        guard process.isRunning else { return }
        let line = "{\"cmd\":\"\(command)\"}\n"
        try? toEngine.fileHandleForWriting.write(contentsOf: Data(line.utf8))
    }

    func stop() {
        send("quit")
        try? toEngine.fileHandleForWriting.close()
        if process.isRunning { process.terminate() }
    }
}

// MARK: the window

final class Controller: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private let engine = Engine()
    private var window: NSWindow!
    private let versionLabel = NSTextField(labelWithString: "Starting…")
    private let codeTitle = NSTextField(labelWithString: "")
    private let codeField = NSTextField(wrappingLabelWithString: "")
    private let codeHelp = NSTextField(wrappingLabelWithString: "")
    private let copyButton = NSButton(title: "Copy the code", target: nil, action: nil)
    private let newCodeButton = NSButton(title: "Make a new code", target: nil, action: nil)
    private let pairedLabel = NSTextField(wrappingLabelWithString: "")
    private let accessLabel = NSTextField(wrappingLabelWithString: "")
    private let askButton = NSButton(title: "Ask macOS to allow it", target: nil, action: nil)
    private let checkButton = NSButton(title: "Check again", target: nil, action: nil)
    private let loginBox = NSButton(checkboxWithTitle: "Start StagePilot Companion when I log in", target: nil, action: nil)
    private let loginNote = NSTextField(wrappingLabelWithString: "")
    private var code: String?
    private var accessOK = false
    private var paired = false
    private var launchedAtLogin = false
    private var timer: Timer?
    private let askedKey = "askedForAccessOnce"

    func applicationDidFinishLaunching(_ note: Notification) {
        NSApp.setActivationPolicy(.accessory)
        // A second copy (a login item and a click) would fight over the port: the one that runs is brought forward.
        let others = NSRunningApplication.runningApplications(withBundleIdentifier: Bundle.main.bundleIdentifier ?? "")
            .filter { $0.processIdentifier != ProcessInfo.processInfo.processIdentifier }
        if let other = others.first {
            other.activate()
            NSApp.terminate(nil)
            return
        }
        let launchEvent = NSAppleEventManager.shared().currentAppleEvent
        launchedAtLogin = launchEvent?.paramDescriptor(forKeyword: 0x7072_6474)?.enumCodeValue == 0x6C67_6974
        buildWindow()
        refreshLogin()
        engine.onEvent = { [weak self] event in self?.handle(event) }
        engine.onEnd = {
            NSApp.terminate(nil)
        }
        do {
            try engine.start()
        } catch {
            versionLabel.stringValue = "The Companion's engine could not start. Reinstall StagePilot Companion."
            show()
            return
        }
        // Not at login with everything in order: the window opens. At login, only when something needs the person.
        if !launchedAtLogin { show() }
        timer = Timer.scheduledTimer(withTimeInterval: 10, repeats: true) { [weak self] _ in
            guard let self = self, !self.accessOK else { return }
            self.engine.send("check_access")
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        show()
        return true
    }

    func applicationWillTerminate(_ note: Notification) { engine.stop() }

    func windowWillClose(_ notification: Notification) {
        // The code was shown once: closing the window forgets it here (the engine never printed it twice).
        code = nil
        render()
    }

    // MARK: events from the engine

    private func handle(_ event: [String: Any]) {
        switch event["event"] as? String {
        case "ready":
            let version = event["version"] as? String ?? "?"
            versionLabel.stringValue = "StagePilot Companion \(version)"
            paired = event["paired"] as? Bool ?? false
            // First use: the real macOS prompt for Accessibility, once; the check below asks for Automation.
            if !UserDefaults.standard.bool(forKey: askedKey) {
                UserDefaults.standard.set(true, forKey: askedKey)
                askMacOS()
            }
            engine.send("check_access")
        case "key":
            code = event["code"] as? String
            paired = false
            show()
        case "paired":
            paired = true
        case "access":
            accessOK = event["ok"] as? Bool ?? false
            accessLabel.stringValue = accessOK
                ? "macOS allows the Companion to control ProPresenter."
                : (event["why"] as? String ?? "macOS has not allowed the Companion yet.")
            if !accessOK && launchedAtLogin { show() }
        case "error":
            versionLabel.stringValue = event["message"] as? String ?? "Something went wrong."
            show()
        default:
            break
        }
        render()
    }

    private func render() {
        if let code = code {
            codeTitle.stringValue = "Pairing code (shown once)"
            codeField.stringValue = code
            codeHelp.stringValue = "In StagePilot open the Presenter Link, press \"Pair the Companion\" and paste this code. It is not shown again."
            copyButton.isHidden = false
        } else {
            codeTitle.stringValue = "Pairing code"
            codeField.stringValue = "Hidden. A code is shown once, when it is made."
            codeHelp.stringValue = ""
            copyButton.isHidden = true
        }
        pairedLabel.stringValue = paired ? "StagePilot is paired with this Companion." : "No StagePilot has paired yet."
        askButton.isHidden = accessOK
    }

    // MARK: actions

    @objc private func copyCode() {
        guard let code = code else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(code, forType: .string)
    }

    @objc private func newCode() { engine.send("new_key") }

    @objc private func checkAgain() { engine.send("check_access") }

    @objc private func askMacOSAction() { askMacOS(); engine.send("check_access") }

    /// The real macOS prompt: it opens System Settings > Privacy & Security > Accessibility with this app in the list.
    private func askMacOS() {
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(options)
    }

    @objc private func toggleLogin() {
        let service = SMAppService.mainApp
        do {
            if loginBox.state == .on { try service.register() } else { try service.unregister() }
        } catch {
            loginNote.stringValue = "macOS did not change the setting: \(error.localizedDescription)"
        }
        refreshLogin()
    }

    @objc private func openLoginItems() { SMAppService.openSystemSettingsLoginItems() }

    private func refreshLogin() {
        switch SMAppService.mainApp.status {
        case .enabled:
            loginBox.state = .on
            loginNote.stringValue = "The Companion opens by itself when you log in."
        case .requiresApproval:
            loginBox.state = .on
            loginNote.stringValue = "macOS wants your approval: System Settings > General > Login Items, then switch StagePilot Companion on."
        default:
            loginBox.state = .off
            loginNote.stringValue = "Off. StagePilot can only use the Companion while it is open."
        }
    }

    // MARK: the window

    private func show() {
        render()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func buildWindow() {
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 480, height: 420), styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
        window.title = "StagePilot Companion"
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.center()

        versionLabel.font = .boldSystemFont(ofSize: 15)
        codeTitle.font = .boldSystemFont(ofSize: 12)
        codeField.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        codeField.isSelectable = true
        for label in [codeHelp, pairedLabel, accessLabel, loginNote] { label.textColor = .secondaryLabelColor }
        copyButton.target = self; copyButton.action = #selector(copyCode)
        newCodeButton.target = self; newCodeButton.action = #selector(newCode)
        askButton.target = self; askButton.action = #selector(askMacOSAction)
        checkButton.target = self; checkButton.action = #selector(checkAgain)
        loginBox.target = self; loginBox.action = #selector(toggleLogin)
        let loginItems = NSButton(title: "Open Login Items", target: self, action: #selector(openLoginItems))
        let codeButtons = NSStackView(views: [copyButton, newCodeButton])
        let accessButtons = NSStackView(views: [askButton, checkButton])
        let stack = NSStackView(views: [
            versionLabel,
            codeTitle, codeField, codeHelp, codeButtons, pairedLabel,
            accessLabel, accessButtons,
            loginBox, loginNote, loginItems,
        ])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.edgeInsets = NSEdgeInsets(top: 20, left: 20, bottom: 20, right: 20)
        stack.translatesAutoresizingMaskIntoConstraints = false
        window.contentView = NSView()
        window.contentView?.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: window.contentView!.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: window.contentView!.trailingAnchor),
            stack.topAnchor.constraint(equalTo: window.contentView!.topAnchor),
            codeField.widthAnchor.constraint(lessThanOrEqualToConstant: 430),
            codeHelp.widthAnchor.constraint(lessThanOrEqualToConstant: 430),
            accessLabel.widthAnchor.constraint(lessThanOrEqualToConstant: 430),
            loginNote.widthAnchor.constraint(lessThanOrEqualToConstant: 430),
        ])
        render()
    }
}

let application = NSApplication.shared
let controller = Controller()
application.delegate = controller
application.run()
