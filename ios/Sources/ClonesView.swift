import SwiftUI

struct CloneLink: Hashable {
    let name: String
}

/// The repositories cloned to this phone.
struct ClonesView: View {
    @Environment(AppModel.self) private var app
    @State private var clones: [CloneInfo]?
    @State private var deleting: (clone: CloneInfo, warning: String)?
    @State private var problem: String?

    var body: some View {
        @Bindable var app = app
        NavigationStack(path: $app.clonePath) {
            List {
                if let problem {
                    Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
                }
                ForEach(clones ?? [], id: \.name) { clone in
                    NavigationLink(value: CloneLink(name: clone.name)) {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(clone.name).font(.headline)
                            Text(clone.from).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                    .swipeActions {
                        // Not a destructive role: that hides the row before
                        // the question is answered.
                        Button("Delete") { askToDelete(clone) }.tint(.red)
                    }
                }
            }
            .overlay {
                if clones?.isEmpty == true {
                    ContentUnavailableView(
                        "Nothing cloned yet", systemImage: "iphone",
                        description: Text("Open a repository and tap Clone to work on it here, even offline."))
                }
            }
            .navigationTitle("On this phone")
            .navigationDestination(for: CloneLink.self) { LocalRepoView(name: $0.name) }
            .navigationDestination(for: LocalPlace.self) { $0.screen }
            .task(id: app.tab) { await reload() }
            .refreshable { await reload() }
            .alert(
                "Delete \(deleting?.clone.name ?? "")?",
                isPresented: .init(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
                presenting: deleting
            ) { item in
                Button("Delete", role: .destructive) { delete(item.clone) }
            } message: {
                Text($0.warning)
            }
        }
    }

    private func reload() async {
        let core = app.core
        clones = try? await offMain { core.clones() }
    }

    private func askToDelete(_ clone: CloneInfo) {
        let core = app.core
        Task {
            let risk = try? await offMain { try core.openClone(name: clone.name).atRisk() }
            let warning =
                switch risk {
                case nil: "Couldn't check whether it has work that isn't on the server."
                case let r? where r.commits == 0 && r.changes == 0 && r.stashes == 0:
                    "Everything in it is on the server, except files Git ignores."
                case let r?:
                    "\(count(r.commits, "commit")), \(count(r.changes, "changed file")) and \(r.stashes == 1 ? "1 stash" : "\(r.stashes) stashes") exist only on this phone. This can't be undone."
                }
            deleting = (clone, warning)
        }
    }

    private func delete(_ clone: CloneInfo) {
        let core = app.core
        Task {
            do {
                try await offMain { try core.deleteClone(name: clone.name) }
                problem = nil
            } catch {
                problem = error.reason
            }
            await reload()
        }
    }
}

/// `1 commit`, `2 commits`
func count(_ n: UInt64, _ noun: String) -> String { "\(n) \(noun)\(n == 1 ? "" : "s")" }

/// Clones a repository, then opens it.
struct CloningView: View {
    let repo: Repo
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var transfer = Transfer()
    @State private var attempt = 0
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            VStack(spacing: 16) {
                if let problem {
                    Text(problem).foregroundStyle(.red)
                    Button("Try again") {
                        self.problem = nil
                        transfer = Transfer()
                        attempt += 1
                    }
                    .buttonStyle(.bordered)
                } else {
                    TransferProgressView(transfer: transfer)
                    Text("Keep Mergewell open until it's done.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            .padding()
            .navigationTitle("Cloning \(repo.fullName())")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                Button("Cancel") {
                    transfer.cancel()
                    dismiss()
                }
            }
        }
        .presentationDetents([.medium])
        .interactiveDismissDisabled(problem == nil)
        .task(id: attempt) { await start() }
    }

    private func start() async {
        let (core, transfer) = (app.core, transfer)
        do {
            let name = try await online { try core.cloneRepo(repo: repo, transfer: transfer) }
            dismiss()
            app.showClone(name)
        } catch {
            problem = error.reason
        }
    }
}

struct TransferProgressView: View {
    let transfer: Transfer

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.3)) { _ in
            let now = transfer.progress()
            VStack(alignment: .leading, spacing: 6) {
                if now.total > 0 {
                    ProgressView(value: Double(min(now.done, now.total)), total: Double(now.total))
                } else {
                    ProgressView(value: 0)
                }
                HStack {
                    Text(now.total > 0 ? "\(now.done) of \(now.total)" : "Contacting the server")
                    Spacer()
                    Text(Int64(clamping: now.bytes), format: .byteCount(style: .file))
                }
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
            }
        }
    }
}

/// Runs something that uses the network for a while: the screen stays on, and
/// iOS is asked for a little more time if the user leaves the app.
@MainActor
func online<T: Sendable>(_ work: @escaping @Sendable () throws -> T) async throws -> T {
    let app = UIApplication.shared
    app.isIdleTimerDisabled = true
    var extra = UIBackgroundTaskIdentifier.invalid
    let end = {
        app.endBackgroundTask(extra)
        extra = .invalid
    }
    extra = app.beginBackgroundTask(expirationHandler: end)
    defer {
        app.isIdleTimerDisabled = false
        end()
    }
    return try await offMain(work)
}
