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

    private func attach(_ app: XCUIApplication, _ name: String) {
        let a = XCTAttachment(screenshot: app.screenshot())
        a.name = name
        a.lifetime = .keepAlways
        add(a)
    }
}
