import XCTest

/// The app against a live abromux server (a test one: see ios/README.md).
/// Skipped unless `TEST_RUNNER_ABROMUX_TEST_SERVER` (its phone URL) and
/// `TEST_RUNNER_ABROMUX_TEST_WORKSPACE` (a workspace with a shell) are set.
final class AbroMuxUITests: XCTestCase {
    private var env: [String: String] { ProcessInfo.processInfo.environment }

    private func launch(restore: Bool = true) throws -> XCUIApplication {
        guard let url = env["ABROMUX_TEST_SERVER"], let ws = env["ABROMUX_TEST_WORKSPACE"] else {
            throw XCTSkip("no test server (ABROMUX_TEST_SERVER, ABROMUX_TEST_WORKSPACE)")
        }
        let id = "11111111-2222-3333-4444-555555555555"
        // Defaults as launch arguments: plist data, `<hex>`.
        func data(_ s: String) -> String { "<" + Data(s.utf8).map { String(format: "%02x", $0) }.joined() + ">" }
        let app = XCUIApplication()
        app.launchArguments = [
            "-servers", data(#"[{"id":"\#(id)","name":"test","url":"\#(url)"}]"#),
            // Without: the app opens on the list.
            "-place", restore ? data(#"{"server":"\#(id)","workspace":"\#(ws)"}"#) : data("{}"),
        ]
        app.launch()
        // iOS asks about notifications once.
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let allow = springboard.buttons["Allow"]
        if allow.waitForExistence(timeout: 4) { allow.tap() }
        return app
    }

    private func button(_ app: XCUIApplication, _ prefix: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).firstMatch
    }

    func testTypingAndThePalette() throws {
        let app = try launch()
        let marker = env["ABROMUX_TEST_MARKER"] ?? "/tmp/abromux-ios-typed"

        // Typing reaches the shell on the server.
        try openTerminal(app)
        app.typeText("echo typed-on-the-iphone > \(marker)\n")
        sleep(2)
        attach(app, "typed")

        // The server's palette: a new workspace folder, named here.
        app.buttons["Command Palette"].firstMatch.tap()
        let search = app.searchFields.firstMatch
        XCTAssert(search.waitForExistence(timeout: 5))
        search.tap()
        search.typeText("folder")
        let folder = button(app, "New Workspace Folder")
        XCTAssert(folder.waitForExistence(timeout: 5))
        attach(app, "palette")
        folder.tap()
        let field = app.textFields.firstMatch
        XCTAssert(field.waitForExistence(timeout: 5))
        field.typeText("made on the iphone\n")
        // It opens there.
        XCTAssert(app.staticTexts["made on the iphone"].waitForExistence(timeout: 10))
        sleep(2)
        attach(app, "new folder")

        // The app's own actions are in the palette too.
        app.buttons["Command Palette"].firstMatch.tap()
        XCTAssert(search.waitForExistence(timeout: 5))
        search.tap()
        search.typeText("insert photo")
        XCTAssert(button(app, "Insert Photo").waitForExistence(timeout: 5))
        app.buttons["Close"].tap()
    }

    /// A workspace opened from the list, with the connection already up:
    /// its terminal shows what's on the screen at once.
    func testOpeningFromTheList() throws {
        let app = try launch(restore: false)
        let name = env["ABROMUX_TEST_OPEN"] ?? "list-test"
        let row = app.staticTexts[name]
        XCTAssert(row.waitForExistence(timeout: 10))
        sleep(2)
        let opened = app.navigationBars[name]
        row.tap()
        XCTAssert(opened.waitForExistence(timeout: 5), "didn't open")
        sleep(2)
        attach(app, "opened from the list")
        // Back, and the same one again: it opens again.
        app.buttons["BackButton"].tap()
        XCTAssert(opened.waitForNonExistence(timeout: 5))
        row.tap()
        XCTAssert(opened.waitForExistence(timeout: 5), "the same workspace didn't open a second time")
        sleep(2)
        attach(app, "opened again")
    }

    /// Back to a tab shown before: its screen, not a blank one.
    func testBackToATab() throws {
        let app = try launch()
        try openTerminal(app)
        app.typeText("clear; echo back-to-this-tab\n")
        sleep(1)
        app.buttons["Hide Keyboard"].tap()
        let first = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "zsh")).firstMatch
        XCTAssert(first.waitForExistence(timeout: 5))
        app.buttons["New Terminal Tab"].tap()
        sleep(3)
        first.tap()
        sleep(2)
        attach(app, "back to the first tab")
    }

    /// A swipe in a program that reads the mouse scrolls it: wheel notches
    /// arrive, not a click or a drag on the characters under the finger.
    func testSwipeScrollsAFullScreenProgram() throws {
        let app = try launch()
        let marker = (env["ABROMUX_TEST_MARKER"] ?? "/tmp/abromux-ios-typed") + "-wheel"
        try? FileManager.default.removeItem(atPath: marker)
        try openTerminal(app)
        // A stand-in full-screen program: the alternate screen, mouse
        // reporting on, and the first bytes it gets written to the marker.
        app.typeText("clear; printf '\\033[?1049h\\033[?1000h\\033[?1006h'; stty raw -echo; "
            + "dd bs=1 count=24 of=\(marker) 2>/dev/null; stty sane; printf '\\033[?1000l\\033[?1006l\\033[?1049l'\n")
        sleep(2)
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.6))
        from.press(forDuration: 0.05, thenDragTo: to, withVelocity: .default, thenHoldForDuration: 0.1)
        sleep(2)
        let got = (try? String(contentsOfFile: marker, encoding: .utf8)) ?? ""
        XCTAssert(got.contains("\u{1b}[<64;"), "wheel up never arrived: \(got.debugDescription)")
        XCTAssertFalse(got.contains("\u{1b}[<0;") || got.contains("\u{1b}[<32;"), "a click or drag arrived: \(got.debugDescription)")
    }

    /// Holding the terminal opens its text, selectable, to copy.
    func testHoldingSelectsText() throws {
        let app = try launch()
        try openTerminal(app)
        app.typeText("echo hold-me-to-copy\n")
        sleep(1)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.25)).press(forDuration: 0.8)
        XCTAssert(app.navigationBars["Select Text"].waitForExistence(timeout: 5))
        XCTAssert(app.textViews.firstMatch.value.map { "\($0)".contains("hold-me-to-copy") } ?? false)
        attach(app, "select text")
        app.buttons["Copy All"].tap()
        XCTAssert(app.buttons["Copied"].waitForExistence(timeout: 2))
        app.buttons["Done"].tap()
    }

    /// The workspace's terminal, with the keyboard: it opens without it,
    /// and a tap brings it.
    private func openTerminal(_ app: XCUIApplication) throws {
        XCTAssert(app.buttons["Command Palette"].waitForExistence(timeout: 10))
        sleep(2)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        // The keyboard's first-run tip.
        let tip = app.buttons["Continue"]
        if tip.waitForExistence(timeout: 2) { tip.tap() }
        XCTAssert(app.keyboards.firstMatch.waitForExistence(timeout: 5), "no keyboard")
    }

    /// The key bar's keys reach the shell: Up brings back the last
    /// command, and ctrl then c interrupts what runs.
    func testKeyBar() throws {
        let app = try launch()
        let marker = (env["ABROMUX_TEST_MARKER"] ?? "/tmp/abromux-ios-typed") + "-keybar"
        try? FileManager.default.removeItem(atPath: marker)
        try openTerminal(app)
        app.typeText("sleep 30; echo slept >> \(marker)\n")
        sleep(1)
        attach(app, "key bar")
        app.buttons["Control"].tap()
        app.typeText("c")
        sleep(1)
        app.typeText("echo after-interrupt >> \(marker)\n")
        sleep(1)
        app.buttons["Up"].tap()
        app.typeText("\n")
        sleep(2)
        let got = (try? String(contentsOfFile: marker, encoding: .utf8)) ?? ""
        XCTAssertEqual(got, "after-interrupt\nafter-interrupt\n")
        app.buttons["Hide Keyboard"].tap()
        XCTAssert(app.keyboards.firstMatch.waitForNonExistence(timeout: 3))
    }

    /// A tab's menu, and Settings.
    func testTabMenuAndSettings() throws {
        let app = try launch()
        try openTerminal(app)
        app.buttons["Hide Keyboard"].tap()
        // The keyboard comes back from its button.
        let show = app.buttons["Show Keyboard"]
        XCTAssert(show.waitForExistence(timeout: 3))
        show.tap()
        XCTAssert(app.keyboards.firstMatch.waitForExistence(timeout: 3))
        app.buttons["Hide Keyboard"].tap()
        XCTAssert(show.waitForExistence(timeout: 3))
        attach(app, "keyboard button")
        let tab = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "zsh")).firstMatch
        XCTAssert(tab.waitForExistence(timeout: 5))
        tab.press(forDuration: 1.0)
        XCTAssert(app.buttons["Rename…"].waitForExistence(timeout: 3))
        attach(app, "tab menu")
        app.buttons["Rename…"].tap()
        let field = app.textFields.firstMatch
        XCTAssert(field.waitForExistence(timeout: 3))
        field.typeText("renamed-tab")
        app.alerts.buttons["Rename"].tap()
        XCTAssert(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "renamed-tab")).firstMatch
            .waitForExistence(timeout: 5))

        app.buttons["Command Palette"].firstMatch.tap()
        let search = app.searchFields.firstMatch
        XCTAssert(search.waitForExistence(timeout: 5))
        search.tap()
        search.typeText("settings")
        let settings = button(app, "Settings")
        XCTAssert(settings.waitForExistence(timeout: 5))
        settings.tap()
        XCTAssert(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        sleep(1)
        attach(app, "settings")
        app.buttons["Done"].tap()
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let a = XCTAttachment(screenshot: app.screenshot())
        a.name = name
        a.lifetime = .keepAlways
        add(a)
    }
}
