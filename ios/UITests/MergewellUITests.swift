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

    /// Clone, edit, commit, push, pull what a teammate pushed, merge, branch.
    /// Signed in by the test before it.
    func test2aWorkOnAClone() throws {
        app.launch()
        app.tabBars.buttons["On this phone"].tap()
        snap("20-no-clones")
        app.tabBars.buttons["Repositories"].tap()
        tap(text(containing: "sample/orchard"))
        tap(app.buttons["Clone"])

        // It opens by itself.
        wait(app.staticTexts["No changes"], 60)
        snap("21-cloned")
        tap(app.buttons["Files"])
        tap(app.staticTexts["README.md"])
        edit(adding: "Water \"twice\" -- a day.\n")
        snap("22-editor")
        app.buttons["Save"].tap()
        app.navigationBars.buttons.firstMatch.tap()
        wait(app.staticTexts["Changed"])
        tap(app.buttons["Changes"])
        tap(app.staticTexts["README.md"])
        // Straight quotes and dashes stay as typed.
        wait(app.descendants(matching: .any)["Added: Water \"twice\" -- a day."].firstMatch)
        snap("23-change")
        app.navigationBars.buttons.firstMatch.tap()

        commit("Water twice a day", screenshot: "24-commit")
        snap("25-committed")
        tap(app.buttons["History"])
        wait(app.staticTexts["Not pushed"])
        snap("26-history")

        // Somebody else pushes first, so this has to be combined.
        teammatePushes()
        tap(app.buttons["Push 1"])
        wait(text(containing: "Pull first"))
        tap(app.buttons["Pull"])
        wait(app.alerts["Combine both sides?"], 60)
        snap("27-diverged")
        app.alerts.buttons["Merge"].tap()
        wait(text(containing: "Merged 1 commit"), 60)
        tap(app.buttons["Files"])
        wait(app.staticTexts["LADDERS.md"])
        tap(app.buttons["Push 2"])
        wait(text(containing: "Everything here is on the server"), 60)
        snap("28-pushed")

        tap(app.buttons["Branch: main"])
        tap(app.buttons["New branch"])
        let name = app.alerts.textFields.firstMatch
        wait(name)
        name.typeText("watering")
        app.alerts.buttons["Create"].tap()
        wait(app.buttons["Branch: watering"])
        tap(app.buttons["Push"])
        wait(text(containing: "Everything here is on the server"), 60)
        tap(app.buttons["Branch: watering"])
        wait(app.buttons["main"])
        snap("29-branches")
        app.buttons["main"].tap()
        wait(app.buttons["Branch: main"])

        // Still there after a restart.
        app.terminate()
        app.launch()
        app.tabBars.buttons["On this phone"].tap()
        wait(app.staticTexts["orchard"])
        snap("30-clones")
    }

    /// Commit some of the lines changed in a file, stash the rest, bring it
    /// back, discard a line, and bring that back too. In the clone from the
    /// test before it.
    func test2bLinesAndStashes() {
        app.launch()
        app.tabBars.buttons["On this phone"].tap()
        tap(app.staticTexts["orchard"])
        tap(app.buttons["Files"])
        tap(app.staticTexts["README.md"])
        edit(adding: "Prune in winter.\nPick in autumn.\n")
        app.buttons["Save"].tap()
        back()
        tap(app.buttons["Changes"])
        tap(app.staticTexts["README.md"])
        tap(line("Added: Pick in autumn."))
        snap("31-some-lines")
        back()
        wait(app.staticTexts["Some lines"])
        commit("Prune in winter", screenshot: "32-commit-some-lines")

        // What was left out is still a change, and the only one.
        tap(app.staticTexts["README.md"])
        wait(line("Added: Pick in autumn."))
        XCTAssertFalse(line("Added: Prune in winter.").exists)
        back()

        tap(app.buttons["Stash"])
        wait(app.staticTexts["No changes"])
        tap(app.staticTexts["Stashes"])
        tap(app.staticTexts["Changes on main"])
        wait(line("Added: Pick in autumn."))
        snap("33-stash")
        tap(app.buttons["Bring back"])
        wait(app.staticTexts["No stashes"])
        back()

        tap(app.staticTexts["README.md"])
        tap(app.buttons["Part"])
        snap("34-part-menu")
        tap(app.buttons["Discard this part"])
        wait(app.staticTexts["No changes"])
        tap(app.staticTexts["Stashes"])
        tap(app.staticTexts["1 line in README.md"])
        tap(app.buttons["Bring back"])
        back()
        wait(app.staticTexts["README.md"])
        snap("35-back-again")
    }

    /// Undo a commit, commit it again with its message still there, add the
    /// rest to it, and reword it. Follows the test before it.
    func test2cUndoAndAmend() {
        app.launch()
        app.tabBars.buttons["On this phone"].tap()
        tap(app.staticTexts["orchard"])
        tap(app.buttons["History"])
        tap(app.buttons["Undo last commit"])
        wait(text(containing: "Undone."))
        snap("36-undone")

        tap(app.buttons["Changes"])
        tap(app.staticTexts["README.md"])
        wait(line("Added: Prune in winter."))
        tap(line("Added: Pick in autumn."))
        back()
        tap(app.buttons["Commit 1 file"])
        wait(app.textFields.matching(NSPredicate(format: "value == 'Prune in winter'")).firstMatch)
        app.navigationBars.buttons["Commit"].tap()
        wait(text(containing: "Committed."))

        tap(app.buttons["Commit 1 file"])
        let amend = app.switches.firstMatch
        wait(amend)
        amend.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        wait(app.navigationBars["Change last commit"])
        wait(app.textFields.matching(NSPredicate(format: "value == 'Prune in winter'")).firstMatch)
        snap("37-amend")
        app.navigationBars.buttons["Save"].tap()
        wait(app.staticTexts["No changes"])

        tap(app.buttons["History"])
        tap(app.buttons["Edit last message"])
        let field = app.textFields["summary"]
        wait(field)
        // At the end of what's there.
        field.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.5)).tap()
        field.typeText(", pick in autumn")
        app.navigationBars.buttons["Save"].tap()
        wait(app.staticTexts["Prune in winter, pick in autumn"])
        snap("38-reworded")
    }

    private func back() { app.navigationBars.buttons.firstMatch.tap() }

    private func line(_ label: String) -> XCUIElement {
        app.descendants(matching: .any)[label].firstMatch
    }

    private func edit(adding line: String) {
        let editor = app.textViews["editor"]
        wait(editor)
        // At the end: a tap below the text puts the cursor there.
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.6)).tap()
        editor.typeText(line)
    }

    private func commit(_ summary: String, screenshot: String) {
        tap(app.buttons["Commit 1 file"])
        let field = app.textFields["summary"]
        tap(field)
        field.typeText(summary)
        // The account's noreply address is filled in.
        let email = NSPredicate(format: "value == '7+ines@users.noreply.github.com'")
        wait(app.textFields.matching(email).firstMatch)
        snap(screenshot)
        app.navigationBars.buttons["Commit"].tap()
        wait(text(containing: "Committed."))
    }

    private func teammatePushes() {
        let done = expectation(description: "pushed")
        URLSession.shared.dataTask(with: URL(string: "http://127.0.0.1:8099/test/teammate")!) { _, answer, _ in
            XCTAssertEqual((answer as? HTTPURLResponse)?.statusCode, 200)
            done.fulfill()
        }.resume()
        wait(for: [done], timeout: 30)
    }

    private func write(_ comment: String) {
        let box = app.textViews["comment"]
        tap(box)
        box.typeText(comment)
        tap(app.buttons["Send"])
    }

    /// Set up syncing on this phone, show the code, refuse a wrong one, and
    /// be asked before replacing what's there. Signed in by the first test.
    func test2dSyncLogins() {
        app.launch()
        app.tabBars.buttons["Accounts"].tap()
        tap(app.staticTexts["Sync logins"])
        snap("40-sync-off")
        let code = app.secureTextFields["code"]
        tap(code)
        code.typeText("hello")
        tap(app.buttons["Join"])
        wait(text(containing: "isn't a Mergewell sync code"))
        tap(app.buttons["Set up on this phone"])
        waitForSync()
        snap("41-sync-on")
        tap(app.buttons["Add a device"])
        wait(app.images["Sync code"])
        snap("42-sync-code")
        app.buttons["Done"].tap()

        tap(app.buttons["Turn off here"])
        tap(app.alerts.buttons["Turn off"])
        tap(app.buttons["Set up on this phone"])
        wait(app.alerts["Replace the synced logins?"], 30)
        snap("43-sync-replace")
        app.alerts.buttons["Replace"].tap()
        waitForSync()
    }

    /// Two branches that add different lines in the same place: stop at the
    /// conflict, cancel, merge again, keep both, and finish. In the clone
    /// from the earlier tests.
    func test2eMergeWithAConflict() {
        app.launch()
        app.tabBars.buttons["On this phone"].tap()
        tap(app.staticTexts["orchard"])
        tap(app.buttons["Branch: main"])
        tap(app.buttons["New branch"])
        let name = app.alerts.textFields.firstMatch
        wait(name)
        name.typeText("signs")
        app.alerts.buttons["Create"].tap()
        wait(app.buttons["Branch: signs"])
        addToReadme("Sign at the gate.")
        tap(app.buttons["Branch: signs"])
        tap(app.buttons["main"])
        wait(app.buttons["Branch: main"])
        addToReadme("Bell at the gate.")

        mergeSigns()
        snap("50-merging")
        tap(app.buttons["Cancel merge"])
        tap(app.alerts.buttons["Cancel merge"])
        wait(app.staticTexts["No changes"])

        mergeSigns()
        tap(app.staticTexts["README.md"])
        wait(app.staticTexts["Conflict 1 of 1"])
        snap("51-conflict")
        tap(app.buttons["Use both for conflict 1"])
        tap(app.buttons["Both, yours first"])
        snap("52-picked")
        tap(app.buttons["Save"])
        tap(app.buttons["Finish merge"])
        wait(text(containing: "Merged. Push"))
        tap(app.buttons["History"])
        wait(app.staticTexts["Merge branch 'signs'"])
        snap("53-merged")
        tap(app.buttons["Files"])
        tap(app.staticTexts["README.md"])
        let editor = app.textViews["editor"]
        wait(editor)
        let readme = editor.value as? String ?? ""
        XCTAssertTrue(readme.contains("Bell at the gate.\nSign at the gate."), readme)
        XCTAssertFalse(readme.contains("<<<<"), readme)
    }

    /// The row reads as one thing: "Status", with this as its value or label.
    private func waitForSync(line: UInt = #line) {
        let done = NSPredicate(format: "label CONTAINS 'Up to date' OR value CONTAINS 'Up to date'")
        wait(app.descendants(matching: .any).matching(done).firstMatch, 30, line: line)
    }

    private func addToReadme(_ line: String) {
        tap(app.buttons["Files"])
        tap(app.staticTexts["README.md"])
        edit(adding: line + "\n")
        app.buttons["Save"].tap()
        back()
        tap(app.buttons["Changes"])
        commit(line, screenshot: "49-commit")
    }

    private func mergeSigns() {
        tap(app.buttons["Branch: main"])
        tap(app.buttons["Merge into main"])
        wait(app.navigationBars["Merge into main"])
        tap(app.buttons["signs"])
        wait(app.buttons["1 file to resolve"])
    }

    /// The real network: names, TLS and a real server's answers.
    func test3BrowseCodebergSignedOut() {
        app.launch()
        tap(app.buttons["Open by address"].firstMatch)
        let address = app.textFields["address"]
        tap(address)
        address.typeText("codeberg.org/forgejo/docs")
        app.buttons["Open"].firstMatch.tap()
        wait(app.staticTexts["docs"], 60)
        snap("15-codeberg-files")
        app.buttons["Commits"].tap()
        wait(app.cells.firstMatch, 60)
        app.cells.firstMatch.tap()
        wait(text(containing: " on 20"), 60)
        snap("16-codeberg-commit")
    }

    func test4BrowserSignInShowsACode() {
        app.launch()
        app.tabBars.buttons["Accounts"].tap()
        tap(app.buttons["Add an account"])
        tap(app.buttons["Sign in with your browser"])
        // GitHub's real sign-in service: only the API is stood in for.
        wait(text(containing: "Enter this code on github.com"), 60)
        snap("17-browser-sign-in")
    }
}
