import XCTest

/// Uses the app like a person would, saving a screenshot of each screen.
/// mock_github.py stands in for GitHub; Codeberg is the real one.
final class MergewellUITests: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() {
        continueAfterFailure = false
        app.launchEnvironment["MERGEWELL_TEST_API"] = "http://127.0.0.1:8099"
    }

    private func snap(_ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    private func wait(_ element: XCUIElement, _ seconds: Double = 20, line: UInt = #line) {
        if !element.waitForExistence(timeout: seconds) {
            snap("missing")
            XCTFail("never appeared: \(element)", line: line)
        }
    }

    private func tap(_ element: XCUIElement, line: UInt = #line) {
        wait(element, line: line)
        element.tap()
    }

    private func text(containing part: String) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", part)).firstMatch
    }

    /// Everything a signed-in user does with a pull request.
    func test1SignInReviewAndMerge() {
        app.launch()
        snap("01-welcome")

        app.tabBars.buttons["Accounts"].tap()
        tap(app.buttons["Check that sign-ins can be saved"])
        wait(text(containing: "Working: the Keychain"))
        if !app.staticTexts["@ines"].exists {
            tap(app.buttons["Add an account"])
            wait(app.buttons["Sign in with your browser"])
            let token = app.secureTextFields["token"]
            tap(token)
            token.typeText("wrong")
            tap(app.buttons["Sign in with token"])
            wait(text(containing: "the token was rejected"))
            snap("02-token-rejected")
            tap(token)
            token.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 8))
            token.typeText("ui-test-token")
            tap(app.buttons["Sign in with token"])
        }
        wait(app.staticTexts["@ines"])
        snap("03-accounts")

        // Still signed in after a restart: it came back from the Keychain.
        app.terminate()
        app.launch()
        tap(text(containing: "sample/orchard"))
        wait(app.staticTexts["src"])
        snap("04-files")
        app.staticTexts["src"].tap()
        tap(app.staticTexts["main.rs"])
        wait(app.textViews["code"])
        snap("05-file")
        app.navigationBars.buttons.firstMatch.tap()
        wait(app.staticTexts["main.rs"])
        app.navigationBars.buttons.firstMatch.tap()

        tap(app.buttons["Commits"])
        tap(app.staticTexts["Sort trees by height"])
        wait(text(containing: "With Tomas"))
        snap("06-commit")
        app.navigationBars.buttons.firstMatch.tap()

        tap(app.buttons["Pull requests"])
        wait(app.staticTexts["Only pick ripe apples"])
        snap("07-pull-requests")
        app.staticTexts["Only pick ripe apples"].tap()
        wait(text(containing: "Tried it on the north field"))
        snap("08-conversation")

        // A comment on a line, then a reply to the thread that's there.
        tap(app.buttons["Changes"])
        tap(app.descendants(matching: .any)["Added:     let mut basket = Basket::with_capacity(40);"].firstMatch)
        write("Nice and clear")
        wait(text(containing: "Nice and clear"))
        snap("09-changes")
        tap(app.buttons["Reply"].firstMatch)
        app.buttons["Cancel"].tap()
        tap(app.buttons["Conversation"])
        tap(app.buttons["Reply"].firstMatch)
        write("Good idea")
        wait(text(containing: "Good idea"))

        tap(app.buttons["Checks"])
        wait(app.staticTexts["build"])
        snap("10-checks")

        tap(app.buttons["Actions"])
        snap("11-actions")
        tap(app.buttons["Review or comment"].firstMatch)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Review'")).element(boundBy: 0))
        tap(app.buttons["Approve"])
        snap("12-review")
        tap(app.buttons["Send"])
        tap(app.buttons["Conversation"])
        wait(app.staticTexts["Approved"])

        tap(app.buttons["Actions"])
        tap(app.buttons["Merge"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'How'")).firstMatch)
        tap(app.buttons["Squash and merge"])
        let delete = app.switches.firstMatch
        wait(delete)
        delete.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        snap("13-merge")
        app.buttons.matching(NSPredicate(format: "label == 'Merge'")).element(boundBy: 0).tap()
        wait(app.staticTexts["Merged."])
        snap("14-merged")
    }

    private func write(_ comment: String) {
        let box = app.textViews["comment"]
        tap(box)
        box.typeText(comment)
        tap(app.buttons["Send"])
    }

    /// The real network: names, TLS and a real server's answers.
    func test2BrowseCodebergSignedOut() {
        app.launch()
        tap(app.buttons["Open by address"].firstMatch)
        let address = app.textFields["address"]
        tap(address)
        address.typeText("codeberg.org/forgejo/docs")
        app.buttons["Open"].firstMatch.tap()
        wait(app.staticTexts["README.md"], 60)
        snap("15-codeberg-files")
        app.buttons["Commits"].tap()
        wait(app.cells.firstMatch, 60)
        app.cells.firstMatch.tap()
        wait(text(containing: " on 20"), 60)
        snap("16-codeberg-commit")
    }

    func test3BrowserSignInShowsACode() {
        app.launch()
        app.tabBars.buttons["Accounts"].tap()
        tap(app.buttons["Add an account"])
        tap(app.buttons["Sign in with your browser"])
        // GitHub's real sign-in service: only the API is stood in for.
        wait(text(containing: "Enter this code on github.com"), 60)
        snap("17-browser-sign-in")
    }
}
