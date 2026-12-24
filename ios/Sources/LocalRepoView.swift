import SwiftUI

/// An open clone, and what the screens about it share.
@MainActor @Observable
final class LocalModel {
    let name: String
    let repo: LocalRepo
    let host: String
    private(set) var overview: Overview
    private(set) var changes: [LocalChange] = []
    /// Goes up when files may have changed, so that lists of them reload.
    private(set) var version = 0
    /// Files not to commit.
    var skipped: Set<String> = []
    /// Files to commit only some lines of.
    var parts: [String: Part] = [:]
    /// The message of a commit that was undone, for the next one.
    var draft: CommitMessage?
    var problem: String?
    var note: String?
    /// The pull or push that's running.
    private(set) var transfer: Transfer?
    private(set) var busy = false

    init(name: String, repo: LocalRepo, host: String, overview: Overview) {
        self.name = name
        self.repo = repo
        self.host = host
        self.overview = overview
    }

    func refresh() async {
        let repo = repo
        do {
            (overview, changes) = try await offMain { (try repo.overview(), try repo.changes()) }
            let paths = Set(changes.map(\.path))
            skipped.formIntersection(paths)
            parts = parts.filter { paths.contains($0.key) }
            version += 1
        } catch {
            problem = error.reason
        }
    }

    /// Runs one thing at a time, then shows how things are now. `nil` if it
    /// failed, and then `problem` says why.
    @discardableResult
    func run<T: Sendable>(_ work: @escaping @Sendable (LocalRepo) throws -> T) async -> T? {
        guard !busy else { return nil }
        busy = true
        defer { busy = false }
        (problem, note) = (nil, nil)
        let repo = repo
        var result: T?
        var failure: String?
        do {
            result = try await offMain { try work(repo) }
        } catch {
            failure = error.reason
        }
        await refresh()
        if let failure { problem = failure }
        return result
    }

    /// The same, for what uses the network.
    func sync<T: Sendable>(_ work: @escaping @Sendable (LocalRepo, Transfer) throws -> T) async -> T? {
        guard !busy else { return nil }
        busy = true
        let transfer = Transfer()
        self.transfer = transfer
        defer { (busy, self.transfer) = (false, nil) }
        (problem, note) = (nil, nil)
        let repo = repo
        var result: T?
        var failure: String?
        do {
            result = try await online { try work(repo, transfer) }
        } catch {
            failure = error.reason
        }
        await refresh()
        if let failure { problem = failure }
        return result
    }
}

extension LocalModel: Hashable {
    nonisolated static func == (a: LocalModel, b: LocalModel) -> Bool { a === b }
    nonisolated func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}

/// A screen inside a clone.
enum LocalPlace: Hashable {
    case folder(LocalModel, path: String)
    case file(LocalModel, path: String)
    case change(LocalModel, path: String)
    case conflict(LocalModel, path: String)
    case commit(LocalModel, sha: String)
    case stashes(LocalModel)
    case stash(LocalModel, Stash)

    @MainActor @ViewBuilder var screen: some View {
        switch self {
        case .folder(let model, let path): LocalFolderView(model: model, path: path)
        case .file(let model, let path): EditorView(model: model, path: path)
        case .change(let model, let path): ChangeView(model: model, path: path)
        case .conflict(let model, let path): ConflictView(model: model, path: path)
        case .commit(let model, let sha):
            let repo = model.repo
            CommitView(sha: sha) { try repo.commitDetail(sha: sha) }
        case .stashes(let model): StashesView(model: model)
        case .stash(let model, let stash): StashView(model: model, stash: stash)
        }
    }
}

struct LocalRepoView: View {
    let name: String
    @Environment(AppModel.self) private var app
    @State private var model: LocalModel?
    @State private var problem: String?

    var body: some View {
        Group {
            if let model {
                LocalRepoContentView(model: model)
            } else if let problem {
                ContentUnavailableView("Couldn't open this", systemImage: "exclamationmark.triangle",
                                       description: Text(problem))
            } else {
                ProgressView()
            }
        }
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            guard model == nil else { return }
            let (core, name) = (app.core, name)
            do {
                let (repo, host, overview) = try await offMain {
                    let repo = try core.openClone(name: name)
                    return (repo, try repo.host(), try repo.overview())
                }
                let opened = LocalModel(name: name, repo: repo, host: host, overview: overview)
                await opened.refresh()
                model = opened
            } catch {
                problem = error.reason
            }
        }
    }
}

private struct LocalRepoContentView: View {
    enum Tab { case changes, files, history }

    @Bindable var model: LocalModel
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    @State private var tab = Tab.changes
    @State private var branching = false
    @State private var diverged: String?
    @State private var needsAuthor = false
    @State private var cancelling = false

    var body: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Button { branching = true } label: {
                        Label(model.overview.branch ?? "No branch", systemImage: "arrow.triangle.branch")
                            .lineLimit(1)
                    }
                    .accessibilityLabel("Branch: \(model.overview.branch ?? "none")")
                    Spacer()
                    Button { pull(merging: false) } label: {
                        Label(label("Pull", model.overview.behind), systemImage: "arrow.down")
                    }
                    Button(action: push) {
                        Label(label("Push", model.overview.ahead), systemImage: "arrow.up")
                    }
                }
                .buttonStyle(.bordered)
                .disabled(model.busy)
                messages
                Picker("Show", selection: $tab) {
                    Text("Changes").tag(Tab.changes)
                    Text("Files").tag(Tab.files)
                    Text("History").tag(Tab.history)
                }
                .pickerStyle(.segmented)
            }
            .padding([.horizontal, .bottom])
            switch tab {
            case .changes: ChangesView(model: model)
            case .files: LocalFolderView(model: model, path: "")
            case .history: HistoryView(model: model)
            }
        }
        .sheet(isPresented: $branching) { LocalBranchesView(model: model) { tab = .changes } }
        .sheet(isPresented: $needsAuthor) { AuthorView(model: model) }
        .alert(
            "Combine both sides?",
            isPresented: .init(get: { diverged != nil }, set: { if !$0 { diverged = nil } }),
            presenting: diverged
        ) { _ in
            Button("Merge") { pull(merging: true) }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text($0)
        }
        .alert("Cancel the merge?", isPresented: $cancelling) {
            Button("Cancel merge", role: .destructive) {
                Task {
                    if await model.run({ try $0.cancelMerge() }) != nil { model.note = "Everything is as it was before" }
                }
            }
            Button("Keep going", role: .cancel) {}
        } message: {
            Text("The files go back to how they were before it. What you resolved so far is lost.")
        }
        // Files may have been changed in another app.
        .onChange(of: phase) { _, now in
            if now == .active, !model.busy { Task { await model.refresh() } }
        }
        .onAppear { Task { if !model.busy { await model.refresh() } } }
    }

    @ViewBuilder private var messages: some View {
        if let transfer = model.transfer {
            HStack {
                TransferProgressView(transfer: transfer)
                Button("Stop") { transfer.cancel() }
            }
        } else if let merging = model.overview.merging {
            HStack {
                Label("Merging \(merging.incoming)", systemImage: "arrow.triangle.merge").foregroundStyle(.orange)
                Spacer()
                Button("Cancel merge") { cancelling = true }.disabled(model.busy)
            }
            .font(.callout)
        } else if model.overview.unfinished {
            Label("Another program started a rebase here. Finish it there first.",
                  systemImage: "exclamationmark.triangle").foregroundStyle(.orange)
        }
        if let problem = model.problem {
            Label(problem, systemImage: "exclamationmark.triangle")
                .font(.callout).foregroundStyle(.red)
        } else if let note = model.note {
            Label(note, systemImage: "checkmark.circle.fill").font(.callout).foregroundStyle(.green)
        }
    }

    private func label(_ word: String, _ n: UInt64) -> String { n == 0 ? word : "\(word) \(n)" }

    private func pull(merging: Bool) {
        let author = app.author(for: model.host)
        if merging && author == nil {
            needsAuthor = true
            return
        }
        Task {
            let result = await model.sync { repo, transfer in
                try repo.pull(transfer: transfer, merger: merging ? author : nil)
            }
            switch result {
            case .upToDate: model.note = "Nothing new on the server"
            case .updated(let n): model.note = "\(count(n, "commit")) came in"
            case .merged(let n): model.note = "Merged \(count(n, "commit")). Push to share the result."
            case .conflicts: tab = .changes
            case .diverged(let ahead, let behind):
                diverged = "You have \(count(ahead, "commit")) the server doesn't, and it has \(count(behind, "commit")) you don't. This makes a merge commit."
            case nil: break
            }
        }
    }

    private func push() {
        Task {
            if await model.sync({ repo, transfer in try repo.push(transfer: transfer) }) != nil {
                model.note = "Everything here is on the server"
            }
        }
    }
}

private struct HistoryView: View {
    let model: LocalModel
    @State private var editing = false

    var body: some View {
        let repo = model.repo
        Fetch(id: model.version, keepsOld: true, load: { _ in try repo.log() }) { commits in
            List {
                if model.overview.amendable != nil, !model.overview.blocked {
                    HStack {
                        Button("Edit last message", systemImage: "pencil") { editing = true }
                        if model.overview.undoable {
                            Spacer()
                            Button("Undo last commit", systemImage: "arrow.uturn.backward", action: undo)
                        }
                    }
                    .font(.callout)
                    .buttonStyle(.borderless)
                    .disabled(model.busy)
                }
                ForEach(commits, id: \.commit.sha, content: row)
            }
            .listStyle(.plain)
            .overlay {
                if commits.isEmpty { ContentUnavailableView("No commits yet", systemImage: "clock") }
            }
        }
        .sheet(isPresented: $editing) { CommitFormView(model: model, onlyMessage: true) }
    }

    private func undo() {
        Task {
            guard let message = await model.run({ try $0.undoCommit() }) else { return }
            model.draft = message
            model.note = "Undone. Its changes are under Changes again."
        }
    }

    private func row(_ item: LocalCommit) -> some View {
        NavigationLink(value: LocalPlace.commit(model, sha: item.commit.sha)) {
            VStack(alignment: .leading, spacing: 3) {
                Text(item.commit.summary).lineLimit(2)
                HStack {
                    Text("\(item.commit.author) · \(item.commit.date) · \(item.commit.sha.prefix(7))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    if item.unpushed { Badge(text: "Not pushed", color: .orange) }
                }
            }
        }
    }
}

extension Overview {
    /// Something has to be finished before anything can be committed.
    var blocked: Bool { unfinished || merging != nil }
}

private struct LocalBranchesView: View {
    let model: LocalModel
    /// A merge stopped at conflicts.
    let onConflicts: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var naming = false
    @State private var newName = ""
    @State private var unmerged: (name: String, reason: String)?
    @State private var blocked: (name: String, reason: String)?

    var body: some View {
        let repo = model.repo
        NavigationStack {
            Fetch(id: model.version, keepsOld: true, load: { _ in try repo.branches() }) { branches in
                List {
                    if let problem = model.problem {
                        Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
                    }
                    Section("On this phone") {
                        ForEach(branches.local, id: \.self) { name in
                            row(name, current: name == branches.current)
                                .swipeActions {
                                    if name != branches.current {
                                        Button("Delete") { delete(name, anyway: false) }.tint(.red)
                                    }
                                }
                        }
                    }
                    if !branches.remote.isEmpty {
                        Section("Only on the server") {
                            ForEach(branches.remote, id: \.self) { row($0, current: false) }
                        }
                    }
                    if let current = branches.current, !model.overview.blocked {
                        let others = branches.local.filter { $0 != current } + branches.remote
                        if !others.isEmpty {
                            Section {
                                NavigationLink {
                                    MergeFromView(model: model, current: current, others: others) { stopped in
                                        dismiss()
                                        if stopped { onConflicts() }
                                    }
                                } label: {
                                    Label("Merge into \(current)", systemImage: "arrow.triangle.merge")
                                }
                            } footer: {
                                Text("Brings another branch's commits into this one.")
                            }
                        }
                    }
                }
            }
            .disabled(model.busy)
            .navigationTitle("Branches")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
                ToolbarItem(placement: .primaryAction) {
                    Button("New branch", systemImage: "plus") { naming = true }
                }
            }
            .alert("New branch", isPresented: $naming) {
                TextField("Name", text: $newName)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                Button("Cancel", role: .cancel) {}
                Button("Create") {
                    let name = newName
                    newName = ""
                    go { try $0.createBranch(name: name) }
                }
            } message: {
                Text("It starts from \(model.overview.branch ?? "here"). Your uncommitted changes come along.")
            }
            .alert(
                "Delete \(unmerged?.name ?? "")?",
                isPresented: .init(get: { unmerged != nil }, set: { if !$0 { unmerged = nil } }),
                presenting: unmerged
            ) { item in
                Button("Delete anyway", role: .destructive) { delete(item.name, anyway: true) }
            } message: {
                Text($0.reason)
            }
            .alert(
                "Stash your changes?",
                isPresented: .init(get: { blocked != nil }, set: { if !$0 { blocked = nil } }),
                presenting: blocked
            ) { item in
                Button("Stash and switch") { go { try $0.stashAndSwitch(name: item.name) } }
                Button("Cancel", role: .cancel) {}
            } message: { item in
                Text("\(item.reason) Or stash them all: they wait under Changes until you bring them back.")
            }
        }
    }

    private func row(_ name: String, current: Bool) -> some View {
        Button {
            if current { dismiss() } else { switchTo(name) }
        } label: {
            HStack {
                Text(name).foregroundStyle(Color.primary)
                Spacer()
                if current { Image(systemName: "checkmark") }
            }
        }
    }

    /// Closes this if it worked.
    private func go(_ work: @escaping @Sendable (LocalRepo) throws -> Void) {
        Task { if await model.run(work) != nil { dismiss() } }
    }

    private func switchTo(_ name: String) {
        Task {
            let reason: String?? = await model.run { repo -> String? in
                do {
                    try repo.switchBranch(name: name)
                    return nil
                } catch AppError.InTheWay(let reason) {
                    return reason
                }
            }
            switch reason {
            case .some(.some(let reason)): blocked = (name, reason)
            case .some(.none): dismiss()
            case nil: break
            }
        }
    }

    private func delete(_ name: String, anyway: Bool) {
        Task {
            let reason: String?? = await model.run { repo -> String? in
                do {
                    try repo.deleteBranch(name: name, anyway: anyway)
                    return nil
                } catch AppError.Unmerged(let reason) {
                    return reason
                }
            }
            if case .some(.some(let reason)) = reason { unmerged = (name, reason) }
        }
    }
}

/// Picks the branch to merge into the checked-out one.
private struct MergeFromView: View {
    let model: LocalModel
    let current: String
    let others: [String]
    /// Told whether it stopped at conflicts.
    let done: (Bool) -> Void
    @Environment(AppModel.self) private var app
    /// The branch to merge once it's known who as.
    @State private var toMerge: String?

    var body: some View {
        List {
            if let problem = model.problem {
                Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            }
            Section("Bring in the commits from") {
                ForEach(others, id: \.self) { name in Button(name) { merge(name) } }
            }
        }
        .disabled(model.busy)
        .overlay { if model.busy { ProgressView() } }
        .navigationTitle("Merge into \(current)")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { model.problem = nil }
        .sheet(isPresented: .init(get: { toMerge != nil }, set: { if !$0 { toMerge = nil } })) {
            let name = toMerge
            AuthorView(model: model) { if let name { merge(name) } }
        }
    }

    private func merge(_ name: String) {
        let author = app.author(for: model.host)
        Task {
            let result = await model.run { try $0.merge(name: name, merger: author) }
            switch result {
            case .upToDate: model.note = "\(name) has nothing new"
            case .updated(let n), .merged(let n):
                model.note = "Merged \(count(n, "commit")) from \(name). Push to share the result."
            case .conflicts:
                done(true)
                return
            // It takes a merge commit, and nobody to make it as.
            case .diverged:
                toMerge = name
                return
            case nil: return
            }
            done(false)
        }
    }
}
