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
    var body: some View {
        TabView {
            ReposView()
                .tabItem { Label("Repositories", systemImage: "books.vertical") }
            AccountsView()
                .tabItem { Label("Accounts", systemImage: "person.crop.circle") }
        }
    }
}

/// The signed-in accounts and recently opened repositories.
@MainActor @Observable
final class AppModel {
    let core: Mergewell
    private(set) var accounts: [Account] = []
    private(set) var recent: [String]

    private static let recentKey = "recentRepositories"

    init() {
        // The list of accounts goes here. Tokens are only in the Keychain.
        core = Mergewell(dataDir: URL.applicationSupportDirectory.path(percentEncoded: false))
        accounts = core.accounts()
        recent = UserDefaults.standard.stringArray(forKey: Self.recentKey) ?? []
    }

    func reloadAccounts() {
        accounts = core.accounts()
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
