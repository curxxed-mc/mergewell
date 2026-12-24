import SwiftUI

@main
struct MergewellApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
                // Text from a forge can link anywhere: only web pages open.
                .environment(\.openURL, OpenURLAction { url in
                    isWebAddress(url) ? .systemAction : .discarded
                })
        }
    }
}

struct RootView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase

    var body: some View {
        @Bindable var app = app
        TabView(selection: $app.tab) {
            ReposView()
                .tabItem { Label("Repositories", systemImage: "books.vertical") }
                .tag(AppTab.repos)
            ClonesView()
                .tabItem { Label("On this phone", systemImage: "iphone") }
                .tag(AppTab.clones)
            AccountsView()
                .tabItem { Label("Accounts", systemImage: "person.crop.circle") }
                .tag(AppTab.accounts)
        }
        // Another device may have changed something meanwhile.
        .onChange(of: phase, initial: true) { _, now in
            if now == .active { Task { await app.sync() } }
        }
    }
}

enum AppTab { case repos, clones, accounts }

/// The signed-in accounts and recently opened repositories.
@MainActor @Observable
final class AppModel {
    let core: Mergewell
    private(set) var accounts: [Account] = []
    private(set) var recent: [String]
    /// The GitHub account the synced logins are kept on, if they are.
    private(set) var syncOwner: String?
    private(set) var syncing = false
    private(set) var syncProblem: String?
    /// Signed in on another device, with its browser.
    private(set) var waiting: [WaitingLogin] = []
    private var syncAgain = false
    var tab = AppTab.repos
    /// The screens open under "On this phone".
    var clonePath = NavigationPath()

    private static let recentKey = "recentRepositories"

    init() {
        // The list of accounts goes here. Tokens are only in the Keychain.
        // Clones go in Documents, where the Files app can show them.
        core = Mergewell(
            dataDir: URL.applicationSupportDirectory.path(percentEncoded: false),
            clonesDir: URL.documentsDirectory.path(percentEncoded: false))
        accounts = core.accounts()
        syncOwner = core.syncOwner()
        recent = UserDefaults.standard.stringArray(forKey: Self.recentKey) ?? []
    }

    /// The user signed in or out.
    func accountsChanged() {
        accounts = core.accounts()
        syncChanged()
        Task { await sync() }
    }

    /// Syncing was turned on or off.
    func syncChanged() {
        syncOwner = core.syncOwner()
        if syncOwner == nil { (waiting, syncProblem) = ([], nil) }
    }

    /// Brings the accounts here and on other devices together, if that's on.
    func sync() async {
        guard syncOwner != nil else { return }
        guard !syncing else {
            syncAgain = true
            return
        }
        syncing = true
        let core = core
        repeat {
            syncAgain = false
            do {
                waiting = try await offMain { try core.syncNow() }
                syncProblem = nil
            } catch {
                syncProblem = error.reason
            }
        } while syncAgain
        syncing = false
        accounts = core.accounts()
        syncChanged()
    }

    func forget(_ login: WaitingLogin) async {
        let core = core
        do {
            try await offMain { try core.forgetWaiting(login: login) }
            await sync()
        } catch {
            syncProblem = error.reason
        }
    }

    func showClone(_ name: String) {
        clonePath = NavigationPath([CloneLink(name: name)])
        tab = .clones
    }

    /// Who commits are by, for each server: a noreply address only counts on
    /// its own.
    func author(for host: String) -> Person? {
        guard let saved = UserDefaults.standard.stringArray(forKey: "author.\(host)"), saved.count == 2
        else { return nil }
        return Person(name: saved[0], email: saved[1])
    }

    func setAuthor(_ author: Person, for host: String) {
        UserDefaults.standard.set([author.name, author.email], forKey: "author.\(host)")
    }

    func opened(_ address: String) {
        recent = Array(([address] + recent.filter { $0 != address }).prefix(8))
        UserDefaults.standard.set(recent, forKey: Self.recentKey)
    }

    func clearRecent() {
        recent = []
        UserDefaults.standard.removeObject(forKey: Self.recentKey)
    }
}
