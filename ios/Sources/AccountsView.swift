import SwiftUI

struct AccountsView: View {
    @Environment(AppModel.self) private var app
    @State private var adding: Adding?
    @State private var removing: Account?
    @State private var problem: String?
    @State private var storage: String?

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(app.accounts, id: \.self) { account in
                        VStack(alignment: .leading) {
                            Text("@\(account.username)").font(.headline)
                            Text(account.host).foregroundStyle(.secondary)
                        }
                        .swipeActions {
                            Button("Sign out", role: .destructive) { removing = account }
                        }
                        .contextMenu {
                            Button("Sign out", role: .destructive) { removing = account }
                        }
                    }
                    Button("Add an account", systemImage: "plus") { adding = Adding(provider: .gitHub) }
                } footer: {
                    Text("Tokens are kept in this phone's Keychain, and only sent to their own server.")
                }
                if !app.waiting.isEmpty {
                    Section("Signed in on another device") {
                        ForEach(app.waiting, id: \.self) { login in
                            HStack {
                                VStack(alignment: .leading) {
                                    Text("@\(login.username)").font(.headline)
                                    Text(login.host).foregroundStyle(.secondary)
                                }
                                Spacer()
                                Button("Sign in") { adding = Adding(provider: login.kind == .gitLab ? .gitLab : .gitHub) }
                                    .buttonStyle(.bordered)
                            }
                            .swipeActions {
                                Button("Remove everywhere") { Task { await app.forget(login) } }.tint(.red)
                            }
                        }
                    }
                }
                Section {
                    NavigationLink {
                        SyncView()
                    } label: {
                        Label("Sync logins", systemImage: "arrow.triangle.2.circlepath")
                            .badge(app.syncOwner == nil ? "Off" : app.syncProblem == nil ? "On" : "Problem")
                    }
                }
                Section {
                    Button("Check that sign-ins can be saved", systemImage: "key") {
                        checkStorage()
                    }
                    if let storage { Text(storage).foregroundStyle(.secondary) }
                }
                Section("About") {
                    LabeledContent("Version", value: version)
                    Link("Source code (GPL-3.0 or later)",
                         destination: URL(string: "https://github.com/curxxed-mc/mergewell")!)
                }
            }
            .navigationTitle("Accounts")
            .sheet(item: $adding) { AddAccountView(provider: $0.provider) }
            .confirmationDialog(
                "Sign out of \(removing?.host ?? "")?",
                isPresented: .init(get: { removing != nil }, set: { if !$0 { removing = nil } }),
                titleVisibility: .visible, presenting: removing
            ) { account in
                Button("Sign out", role: .destructive) { signOut(account) }
            } message: { account in
                Text(aboutSigningOut(account))
            }
            .alert("Couldn't sign out",
                   isPresented: .init(get: { problem != nil }, set: { if !$0 { problem = nil } })
            ) {} message: { Text(problem ?? "") }
        }
    }

    private var version: String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.2.0"
    }

    private func aboutSigningOut(_ account: Account) -> String {
        let here = "This deletes the saved token from this phone."
        if app.syncOwner == nil { return here }
        return app.core.syncNeeds(account: account)
            ? "\(here) It also turns off login sync here, because your logins are kept on this account."
            : "\(here) Your other synced devices are signed out too."
    }

    private func signOut(_ account: Account) {
        let core = app.core
        Task {
            do {
                try await offMain { try core.signOut(account: account) }
            } catch {
                problem = error.reason
            }
            app.accountsChanged()
        }
    }

    private func checkStorage() {
        let core = app.core
        storage = nil
        Task {
            let found = try? await offMain { core.storageProblem() }
            storage = (found ?? nil).map { "Not working: \($0)" } ?? "Working: the Keychain saved, returned and deleted a test entry."
        }
    }
}

private struct Adding: Identifiable {
    let id = UUID()
    let provider: Provider
}

/// Somewhere to sign in to.
enum Provider: String, CaseIterable, Identifiable {
    case gitHub = "GitHub"
    case gitLab = "GitLab"
    case codeberg = "Codeberg"
    case ownGitLab = "Self-hosted GitLab"
    case ownForgejo = "Self-hosted Forgejo or Gitea"

    var id: Self { self }

    var kind: ForgeKind {
        switch self {
        case .gitHub: .gitHub
        case .gitLab, .ownGitLab: .gitLab
        case .codeberg, .ownForgejo: .forgejo
        }
    }

    /// `nil` when the user has to say.
    var host: String? {
        switch self {
        case .gitHub: "github.com"
        case .gitLab: "gitlab.com"
        case .codeberg: "codeberg.org"
        case .ownGitLab, .ownForgejo: nil
        }
    }
}

struct AddAccountView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State var provider = Provider.gitHub
    @State private var ownHost = ""
    @State private var token = ""
    @State private var busy = false
    @State private var problem: String?
    @State private var signIn: SignIn?

    private var host: String {
        provider.host ?? ownHost.trimmingCharacters(in: .whitespaces)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker("Service", selection: $provider) {
                        ForEach(Provider.allCases) { Text($0.rawValue).tag($0) }
                    }
                    if provider.host == nil {
                        TextField("Server, like git.example.org", text: $ownHost)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }
                }
                if app.core.hasBrowserSignIn(kind: provider.kind, host: host) {
                    Section {
                        Button("Sign in with your browser", systemImage: "safari") { start() }
                    } footer: {
                        Text("You approve a short code on \(host). Your password never comes here.")
                    }
                }
                Section {
                    SecureField("Token", text: $token)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("token")
                    Button("Sign in with token") { useToken() }
                        .disabled(token.isEmpty || host.isEmpty)
                    if let page = webURL(tokenPage(kind: provider.kind, host: host)) {
                        Link("Create a token on \(host)", destination: page)
                    }
                } header: {
                    Text("Or use a token")
                } footer: {
                    Text(tokenHint(kind: provider.kind))
                }
                if let problem {
                    Section { Text(problem).foregroundStyle(.red) }
                }
            }
            .disabled(busy)
            .overlay { if busy { ProgressView() } }
            .navigationTitle("Add an account")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
            .onChange(of: provider) { problem = nil }
            .navigationDestination(item: $signIn) { BrowserSignInView(signIn: $0, host: host, done: done) }
        }
    }

    private func done() {
        app.accountsChanged()
        dismiss()
    }

    private func start() {
        let (core, kind, host) = (app.core, provider.kind, host)
        perform { try core.startSignIn(kind: kind, host: host) } then: { signIn = $0 }
    }

    private func useToken() {
        let (core, kind, host, token) = (app.core, provider.kind, host, token)
        perform { try core.signInWithToken(kind: kind, host: host, token: token) } then: { _ in
            self.token = ""
            done()
        }
    }

    private func perform<T: Sendable>(
        _ work: @escaping @Sendable () throws -> T, then: @escaping (T) -> Void
    ) {
        busy = true
        problem = nil
        Task {
            do { then(try await offMain(work)) } catch { problem = error.reason }
            busy = false
        }
    }
}

/// Shows the code to approve, and waits for that.
struct BrowserSignInView: View {
    let signIn: SignIn
    let host: String
    let done: () -> Void

    @State private var browsing = false
    @State private var problem: String?
    @State private var attempt = 0

    var body: some View {
        VStack(spacing: 24) {
            Text("Enter this code on \(host):")
            Text(signIn.userCode())
                .font(.system(.largeTitle, design: .monospaced).bold())
                .textSelection(.enabled)
            Button("Copy the code and open \(host)") {
                UIPasteboard.general.string = signIn.userCode()
                browsing = true
            }
            .buttonStyle(.borderedProminent)
            if let problem {
                Text(problem).foregroundStyle(.red).multilineTextAlignment(.center)
                Button("Try again") {
                    self.problem = nil
                    attempt += 1
                }
            } else {
                ProgressView("Waiting for you to approve it")
            }
            Spacer()
        }
        .padding()
        .navigationTitle("Sign in")
        // In the app rather than in Safari: iOS pauses apps you leave.
        .sheet(isPresented: $browsing) {
            if let url = webURL(signIn.url()) { SafariView(url: url).ignoresSafeArea() }
        }
        .task(id: attempt) { await wait() }
    }

    private func wait() async {
        let signIn = signIn
        while !Task.isCancelled {
            do {
                switch try await offMain({ try signIn.poll() }) {
                case .waiting(let seconds):
                    try await Task.sleep(for: .seconds(Double(seconds)))
                case .done:
                    browsing = false
                    done()
                    return
                }
            } catch is CancellationError {
                return
            } catch {
                browsing = false
                problem = error.reason
                return
            }
        }
    }
}

extension SignIn: Identifiable, Hashable {
    public static func == (a: SignIn, b: SignIn) -> Bool { a === b }
    public func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}
