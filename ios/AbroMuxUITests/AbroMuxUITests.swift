import XCTest

/// The app against a live abromux server (a test one: see ios/README.md).
/// Skipped unless `TEST_RUNNER_ABROMUX_TEST_SERVER` (its phone URL) and
/// `TEST_RUNNER_ABROMUX_TEST_WORKSPACE` (a workspace with a shell) are set.
final class AbroMuxUITests: XCTestCase {
    private var env: [String: String] { ProcessInfo.processInfo.environment }

    private func launch() throws -> XCUIApplication {
        guard let url = env["ABROMUX_TEST_SERVER"], let ws = env["ABROMUX_TEST_WORKSPACE"] else {
            throw XCTSkip("no test server (ABROMUX_TEST_SERVER, ABROMUX_TEST_WORKSPACE)")
        }
        let id = "11111111-2222-3333-4444-555555555555"
        // Defaults as launch arguments: plist data, `<hex>`.
        func data(_ s: String) -> String { "<" + Data(s.utf8).map { String(format: "%02x", $0) }.joined() + ">" }
        let app = XCUIApplication()
        app.launchArguments = [
            "-servers", data(#"[{"id":"\#(id)","name":"test","url":"\#(url)"}]"#),
            "-place", data(#"{"server":"\#(id)","workspace":"\#(ws)"}"#),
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
        XCTAssert(app.buttons["Command Palette"].waitForExistence(timeout: 10))
        sleep(2)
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

    /// A swipe in a program that reads the mouse scrolls it: wheel notches
    /// arrive, not a click or a drag on the characters under the finger.
    func testSwipeScrollsAFullScreenProgram() throws {
        let app = try launch()
        let marker = (env["ABROMUX_TEST_MARKER"] ?? "/tmp/abromux-ios-typed") + "-wheel"
        try? FileManager.default.removeItem(atPath: marker)
        XCTAssert(app.buttons["Command Palette"].waitForExistence(timeout: 10))
        sleep(2)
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
        XCTAssert(app.buttons["Command Palette"].waitForExistence(timeout: 10))
        sleep(2)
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

    private func attach(_ app: XCUIApplication, _ name: String) {
        let a = XCTAttachment(screenshot: app.screenshot())
        a.name = name
        a.lifetime = .keepAlways
        add(a)
    }
}
