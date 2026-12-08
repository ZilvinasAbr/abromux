import SwiftUI
import UIKit

/// The app's own settings (UserDefaults; the views use the same keys with
/// `@AppStorage`).
enum Prefs {
    static let hapticsKey = "haptics"
    static let openKeyboardKey = "openKeyboard"
    static let zoomKey = "zoom"
    static let cursorKey = "cursor"

    /// A light tap on key bar keys and gestures.
    static var haptics: Bool { UserDefaults.standard.object(forKey: hapticsKey) as? Bool ?? true }
    /// Show the keyboard when a terminal opens; off: tap the terminal for it.
    static var openKeyboard: Bool { UserDefaults.standard.object(forKey: openKeyboardKey) as? Bool ?? false }
    /// Points over or under the base font.
    static var zoom: CGFloat { CGFloat(UserDefaults.standard.double(forKey: zoomKey)) }
}

extension Notification.Name {
    /// A setting the open terminals follow changed.
    static let prefsChanged = Notification.Name("abromux.prefsChanged")
}

enum CursorChoice: String, CaseIterable, Identifiable {
    case block, bar, underline
    var id: String { rawValue }
    var title: String { rawValue.capitalized }
}

struct SettingsView: View {
    @EnvironmentObject var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @AppStorage(Prefs.hapticsKey) private var haptics = true
    @AppStorage(Prefs.openKeyboardKey) private var openKeyboard = false
    @AppStorage(Prefs.zoomKey) private var zoom = 0.0
    @AppStorage(Prefs.cursorKey) private var cursor = CursorChoice.block.rawValue

    private var version: String {
        let v = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "?"
        let b = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "?"
        return "\(v) (\(b))"
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Stepper(value: $zoom, in: -4...10, step: 1) {
                        LabeledContent("Font Size", value: "\(Int(TerminalController.baseFont + zoom)) pt")
                    }
                    Picker("Cursor", selection: $cursor) {
                        ForEach(CursorChoice.allCases) { Text($0.title).tag($0.rawValue) }
                    }
                    FontPreview(size: TerminalController.baseFont + zoom)
                } header: {
                    Text("Terminal")
                } footer: {
                    Text("Pinch a terminal to change the size there too.")
                }

                Section {
                    Toggle("Open Keyboard with Terminal", isOn: $openKeyboard)
                    Toggle("Haptic Feedback", isOn: $haptics)
                } header: {
                    Text("Keyboard")
                } footer: {
                    Text("With the keyboard closed, tap the terminal to type. Hold ctrl or opt once for the next key; tap it twice to keep it on.")
                }

                Section("Gestures") {
                    Hint(symbol: "hand.draw", title: "Swipe", text: "Scrolls the terminal, and full-screen programs like Claude Code.")
                    Hint(symbol: "hand.point.up.left", title: "Hold", text: "Opens the terminal's text to select and copy.")
                    Hint(symbol: "arrow.up.left.and.arrow.down.right", title: "Pinch", text: "Changes the font size.")
                    Hint(symbol: "hand.tap", title: "Tap", text: "Clicks, in programs that use the mouse.")
                }

                Section("About") {
                    LabeledContent("Version", value: version)
                    ForEach(app.servers) { c in
                        if let s = app.session(c.id) {
                            LabeledContent(c.name, value: s.info["version"].string ?? "—")
                        }
                    }
                    Button("Copy Version Info") {
                        var lines = ["AbroMux for iPhone \(version)", "iOS \(UIDevice.current.systemVersion)"]
                        for c in app.servers {
                            lines.append("\(c.name): \(app.session(c.id)?.info["version"].string ?? "not connected")")
                        }
                        UIPasteboard.general.string = lines.joined(separator: "\n")
                        app.say("Copied")
                    }
                }
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
            .onChange(of: zoom) { _, _ in NotificationCenter.default.post(name: .prefsChanged, object: nil) }
            .onChange(of: cursor) { _, _ in NotificationCenter.default.post(name: .prefsChanged, object: nil) }
        }
    }
}

private struct FontPreview: View {
    let size: CGFloat

    var body: some View {
        Text("~/code $ git status\nOn branch main")
            .font(.system(size: size, design: .monospaced))
            .foregroundStyle(Color(white: 0.9))
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(10)
            .background(Color(white: 0.08), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .listRowInsets(EdgeInsets(top: 6, leading: 12, bottom: 6, trailing: 12))
            .animation(.snappy, value: size)
            .accessibilityHidden(true)
    }
}

private struct Hint: View {
    let symbol: String
    let title: String
    let text: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: symbol).foregroundStyle(.tint).frame(width: 24)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(text).font(.footnote).foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
    }
}
