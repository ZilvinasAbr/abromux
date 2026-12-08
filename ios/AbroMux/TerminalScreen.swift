import SwiftTerm
import SwiftUI
import UIKit

/// One terminal on a server, streamed (`surface.stream`) into SwiftTerm,
/// with what's typed sent back (`surface.send_text`, `surface.send_key`).
///
/// The size: the phone takes the terminal's size when it opens it
/// (`surface.own` with `take`), and the program draws for the phone. If
/// the Mac takes it back, the font shrinks to fit the Mac's columns in the
/// width until the phone takes it again (Fit to Phone, or typing there).
@MainActor
final class TerminalController: NSObject, ObservableObject, TerminalViewDelegate {
    let session: ServerSession
    let surface: String
    @Published private(set) var note: String?
    /// The Mac (or another phone) sets the size, not this phone.
    @Published private(set) var sizedElsewhere = false
    @Published var zoom: CGFloat = Prefs.zoom {
        didSet {
            guard zoom != oldValue else { return }
            UserDefaults.standard.set(Double(zoom), forKey: Prefs.zoomKey)
            fit()
        }
    }
    /// The terminal's text, held to select and copy.
    @Published var selecting: SelectText?
    /// The program's colors, for around the terminal and the text sheet.
    @Published private(set) var background: UIColor = .black
    @Published private(set) var foreground = UIColor(white: 0.9, alpha: 1)
    weak var view: TerminalView?
    private var sub: Subscription?
    private var client: String?
    private var owner: String?
    private var remote = (cols: 80, rows: 24)
    private var asked = ""
    private var claimTask: Task<Void, Never>?
    private var started = false
    private var closed = false
    private var alt = false

    static let baseFont: CGFloat = 11

    private var prefsObserver: NSObjectProtocol?

    init(session: ServerSession, surface: String) {
        self.session = session
        self.surface = surface
        super.init()
        prefsObserver = NotificationCenter.default.addObserver(forName: .prefsChanged, object: nil, queue: .main) {
            [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.zoom = Prefs.zoom
                self.applyCursor()
            }
        }
    }

    /// The cursor from Settings, steady: a blinking one animates forever
    /// (battery, and the app never settles).
    static var cursorStyle: CursorStyle {
        switch CursorChoice(rawValue: UserDefaults.standard.string(forKey: Prefs.cursorKey) ?? "") ?? .block {
        case .block: return .steadyBlock
        case .bar: return .steadyBar
        case .underline: return .steadyUnderline
        }
    }

    func applyCursor() {
        view?.getTerminal().setCursorStyle(Self.cursorStyle)
    }

    func paste() {
        guard let s = UIPasteboard.general.string, !s.isEmpty else { session.app?.say("Nothing to paste"); return }
        type(s)
    }

    private var mine: Bool { owner != nil && owner == client }

    func attach(_ v: TerminalView) {
        view = v
        v.terminalDelegate = self
        v.font = UIFont.monospacedSystemFont(ofSize: ownFont, weight: .regular)
        v.optionAsMetaKey = true
        // A new view for a tab shown before (back to it): it's blank, so
        // the screen again, not just what comes next.
        if let sub { return sub.restart() }
        sub = session.connection.subscribe(
            "surface.stream", ["surface": .string(surface)],
            onStart: { [weak self] r in self?.start(r) },
            onData: { [weak self] d in self?.data(d) },
            onEnd: { [weak self] in
                guard let self, !self.closed else { return }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in
                    guard let self, !self.closed, self.session.connection.isUp else { return }
                    self.sub?.restart()
                }
            },
            onError: { [weak self] e in self?.note = e }
        )
    }

    func detach() {
        sub?.cancel()
        sub = nil
        claimTask?.cancel()
    }

    private func start(_ r: JSON) {
        guard let v = view else { return }
        note = nil
        // The size is the phone's when it opens the terminal, and again
        // after a reconnect if it had it; not when the Mac took it back.
        let take = !started || mine
        started = true
        client = r["client"].string
        owner = r["owner"].string
        asked = ""
        alt = r["alt"].bool ?? false
        remote = (r["cols"].int ?? 80, r["rows"].int ?? 24)
        v.feed(text: "\u{1b}c")
        if let bg = UIColor(hex: r["bg"].string) {
            v.nativeBackgroundColor = bg
            v.backgroundColor = bg
            background = bg
        }
        if let fg = UIColor(hex: r["fg"].string) {
            v.nativeForegroundColor = fg
            foreground = fg
        }
        if let c = UIColor(hex: r["cursor"].string ?? r["fg"].string) { v.caretColor = c }
        if !mine { v.resize(cols: remote.cols, rows: remote.rows) }
        if let vt = r["vt"].string { v.feed(text: vt) }
        if r["mouse"].bool == true { v.feed(text: "\u{1b}[?1000h\u{1b}[?1006h") }
        fit()
        if take { claim(take: true) }
    }

    private func data(_ d: JSON) {
        guard let v = view else { return }
        if let out = d["output"].string, let bytes = Data(base64Encoded: out) {
            v.feed(byteArray: ArraySlice(bytes))
            // Started on a full-screen program's screen: the normal screen
            // under it never came, so take a fresh start once it's left.
            if alt, let s = String(data: bytes.prefix(65536), encoding: .utf8),
               s.contains("\u{1b}[?1049l") || s.contains("\u{1b}[?1047l") || s.contains("\u{1b}[?47l")
            {
                alt = false
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in self?.sub?.restart() }
            }
        } else if let size = d["resize"].array.compactMap(\.int) as [Int]?, size.count == 2 {
            remote = (size[0], size[1])
            if !mine {
                v.resize(cols: remote.cols, rows: remote.rows)
                fit()
            }
        } else if case .object(let o) = d, o.keys.contains("owner") {
            owner = d["owner"].string
            fit()
        } else if d["closed"].bool == true {
            closed = true
            note = "This terminal closed."
            session.refreshSoon()
        } else if d["behind"].bool == true {
            sub?.restart()
        }
    }

    private var ownFont: CGFloat { max(5, min(24, Self.baseFont + zoom)) }

    /// The font for who sizes the terminal: the phone's own, or one that
    /// fits the other side's columns in the width.
    func fit() {
        guard let v = view else { return }
        let elsewhere = client != nil && !mine
        if sizedElsewhere != elsewhere { sizedElsewhere = elsewhere }
        let size: CGFloat
        if mine || client == nil {
            size = ownFont
        } else {
            let width = max(100, v.bounds.width - 4)
            let advance = ("W" as NSString).size(withAttributes: [
                .font: UIFont.monospacedSystemFont(ofSize: 10, weight: .regular),
            ]).width / 10
            let fitting = (width / (CGFloat(remote.cols) * advance) * 10).rounded(.down) / 10
            size = max(5, min(24, max(5, min(15, fitting)) + zoom))
        }
        if abs(v.font.pointSize - size) > 0.05 {
            v.font = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
        }
        if !mine, client != nil {
            // SwiftTerm sizes the grid from the frame: keep the other
            // side's, which the program draws for.
            let t = v.getTerminal()
            if t.cols != remote.cols || t.rows != remote.rows { v.resize(cols: remote.cols, rows: remote.rows) }
        }
    }

    /// Ask for the phone's size: `take` makes it the owner now; without,
    /// only the size it asks for changes (debounced: rotating, the keyboard).
    func claim(take: Bool) {
        guard client != nil, let v = view else { return }
        claimTask?.cancel()
        claimTask = Task { [weak self] in
            if !take { try? await Task.sleep(for: .milliseconds(150)) }
            guard let self, !Task.isCancelled, self.session.connection.isUp else { return }
            if take, !self.mine {
                // Back to the phone's font, so the grid fills the screen.
                v.font = UIFont.monospacedSystemFont(ofSize: self.ownFont, weight: .regular)
                v.setNeedsLayout()
                v.layoutIfNeeded()
            }
            let (cols, rows) = self.phoneSize()
            let key = "\(cols)x\(rows)"
            if !take, key == self.asked { return }
            self.asked = key
            // This side first: the program redraws for the new size as soon
            // as the server resizes, and that output has to land on a grid
            // already that size. Resizing after it (when the answer came)
            // left a full-screen program's screen blank until reopened.
            let t = v.getTerminal()
            if take || self.mine, t.cols != cols || t.rows != rows { v.resize(cols: cols, rows: rows) }
            do {
                let r = try await self.session.connection.call("surface.own", [
                    "surface": .string(self.surface), "cols": .number(Double(cols)), "rows": .number(Double(rows)),
                    "take": .bool(take),
                ])
                if case .object(let o) = r, o.keys.contains("owner") {
                    self.owner = r["owner"].string
                    if self.mine { v.resize(cols: cols, rows: rows) }
                    self.fit()
                }
            } catch {
                self.asked = ""
                self.fit()
            }
        }
    }

    /// The columns and rows that fill the view at the phone's font.
    private func phoneSize() -> (Int, Int) {
        guard let v = view else { return (80, 24) }
        let font = UIFont.monospacedSystemFont(ofSize: ownFont, weight: .regular)
        let cell = ("W" as NSString).size(withAttributes: [.font: font])
        let cols = Int((v.bounds.width - 4) / max(1, cell.width))
        let rows = Int((v.bounds.height - 4) / max(1, ceil(font.lineHeight)))
        return (max(2, cols), max(1, rows))
    }

    // MARK: Typing

    private static let keys: [String: String] = [
        "\r": "enter", "\u{7f}": "backspace", "\u{1b}": "escape", "\t": "tab",
        "\u{1b}[A": "up", "\u{1b}[B": "down", "\u{1b}[C": "right", "\u{1b}[D": "left",
        "\u{1b}OA": "up", "\u{1b}OB": "down", "\u{1b}OC": "right", "\u{1b}OD": "left",
        "\u{1b}[Z": "shift-tab", "\u{1b}[H": "home", "\u{1b}[F": "end",
        "\u{1b}[5~": "pageup", "\u{1b}[6~": "pagedown", "\u{1b}[3~": "delete",
    ]

    /// Text into the terminal, as typed: keys SwiftTerm encodes become the
    /// server's keys, so they're sent in the modes the program asked for.
    func type(_ text: String) {
        if let k = Self.keys[text] { return key(k) }
        if text.unicodeScalars.count == 1, let c = text.unicodeScalars.first, c.value < 27, c.value > 0 {
            return key("ctrl-" + String(UnicodeScalar(c.value + 96)!))
        }
        if !mine, client != nil { claim(take: true) }
        send("surface.send_text", ["surface": .string(surface), "text": .string(text), "raw": true])
    }

    /// A swipe in a full-screen program: wheel notches at the cell it
    /// started on where the program reads the mouse, else Up/Down. Neither
    /// takes the terminal's size, as typing would: it's only looking.
    func scroll(lines: Int, col: Int, row: Int, mouse: Bool) {
        let back = lines > 0
        let n = abs(lines)
        if mouse {
            let notch = "\u{1b}[<\(back ? 64 : 65);\(col);\(row)M"
            send("surface.send_text", [
                "surface": .string(surface), "text": .string(String(repeating: notch, count: n)), "raw": true,
            ])
        } else {
            for _ in 0..<n { key(back ? "up" : "down") }
        }
    }

    func key(_ k: String) {
        send("surface.send_key", ["surface": .string(surface), "key": .string(k)])
    }

    /// A path for the program to use (an upload's): quoted as one word.
    func typePath(_ path: String) {
        let safe = path.allSatisfy { $0.isLetter || $0.isNumber || "/._-+~".contains($0) }
        let word = safe ? path : "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
        send("surface.send_text", ["surface": .string(surface), "text": .string(word + " "), "raw": true])
    }

    /// Sent at once, so keys go in the order they were typed.
    private func send(_ method: String, _ p: JSON) {
        session.connection.send(method, p) { [weak self] r in
            if case .failure(let e) = r { self?.session.app?.say(e.localizedDescription) }
        }
    }

    // MARK: TerminalViewDelegate

    nonisolated func send(source: TerminalView, data: ArraySlice<UInt8>) {
        let text = String(decoding: data, as: UTF8.self)
        MainActor.assumeIsolated { self.type(text) }
    }

    nonisolated func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
        Task { @MainActor in
            if self.mine { self.claim(take: false) }
        }
    }

    nonisolated func setTerminalTitle(source: TerminalView, title: String) {}
    nonisolated func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
    nonisolated func scrolled(source: TerminalView, position: Double) {}
    nonisolated func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
        guard let url = URL(string: link), ["http", "https"].contains(url.scheme ?? "") else { return }
        Task { @MainActor in UIApplication.shared.open(url) }
    }
    nonisolated func bell(source: TerminalView) {}
    nonisolated func clipboardCopy(source: TerminalView, content: Data) {
        if let s = String(data: content, encoding: .utf8) {
            Task { @MainActor in UIPasteboard.general.string = s }
        }
    }
    nonisolated func clipboardRead(source: TerminalView) -> Data? { nil }
    nonisolated func iTermContent(source: TerminalView, content: ArraySlice<UInt8>) {}
    nonisolated func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}
}

/// SwiftTerm's view in SwiftUI.
struct TerminalScreen: UIViewRepresentable {
    @ObservedObject var controller: TerminalController

    func makeUIView(context: Context) -> TerminalView {
        let v = TouchTerminalView(frame: .zero,
                                  options: TerminalOptions(cursorStyle: TerminalController.cursorStyle, scrollback: 5000))
        v.install()
        let c = controller
        let bar = KeyBar(terminal: v)
        bar.onKey = { [weak c] k in c?.key(k) }
        bar.onText = { [weak c] t in c?.type(t) }
        bar.onPaste = { [weak c] in c?.paste() }
        v.inputAccessoryView = bar
        v.onScroll = { [weak c] lines, col, row, mouse in c?.scroll(lines: lines, col: col, row: row, mouse: mouse) }
        v.onSelectText = { [weak c] text, line in c?.selecting = SelectText(text: text, line: line) }
        v.onZoom = { [weak c] step in
            guard let c else { return }
            c.zoom = max(-4, min(10, c.zoom + CGFloat(step)))
        }
        v.backgroundColor = .black
        v.nativeBackgroundColor = .black
        v.nativeForegroundColor = UIColor(white: 0.9, alpha: 1)
        controller.attach(v)
        // The screen first; a tap brings the keyboard (Settings to change).
        if Prefs.openKeyboard { DispatchQueue.main.async { _ = v.becomeFirstResponder() } }
        return v
    }

    func updateUIView(_ v: TerminalView, context: Context) {
        DispatchQueue.main.async { controller.fit() }
    }

    static func dismantleUIView(_ v: TerminalView, coordinator: ()) {
        v.terminalDelegate = nil
    }
}

extension UIColor {
    /// `#rrggbb`.
    convenience init?(hex: String?) {
        guard var h = hex?.trimmingCharacters(in: .whitespaces), !h.isEmpty else { return nil }
        if h.hasPrefix("#") { h.removeFirst() }
        guard h.count == 6, let n = UInt32(h, radix: 16) else { return nil }
        self.init(red: CGFloat((n >> 16) & 0xff) / 255, green: CGFloat((n >> 8) & 0xff) / 255,
                  blue: CGFloat(n & 0xff) / 255, alpha: 1)
    }
}
