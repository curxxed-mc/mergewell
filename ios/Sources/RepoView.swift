import SwiftUI

/// A screen inside a repository.
enum RepoPlace: Hashable {
    case folder(Repo, branch: String, path: String)
    case file(Repo, branch: String, entry: FileEntry)
    case commit(Repo, sha: String)
    case pull(Repo, PullRequest)

    @MainActor @ViewBuilder var screen: some View {
        switch self {
        case .folder(let repo, let branch, let path):
            FolderView(repo: repo, branch: branch, path: path)
                .navigationTitle(path.split(separator: "/").last.map(String.init) ?? path)
                .navigationBarTitleDisplayMode(.inline)
        case .file(let repo, let branch, let entry):
            FileView(repo: repo, branch: branch, entry: entry)
        case .commit(let repo, let sha):
            CommitView(sha: sha) { try repo.commit(sha: sha) }
        case .pull(let repo, let pull):
            PullView(repo: repo, pull: pull)
        }
    }
}

extension Repo: Hashable {
    public static func == (a: Repo, b: Repo) -> Bool { a === b }
    public func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }

    /// `#12`, or `!12` on GitLab.
    func label(_ number: UInt64) -> String { "\(usesMergeRequests() ? "!" : "#")\(number)" }
    var pullNoun: String { usesMergeRequests() ? "merge request" : "pull request" }
}

struct RepoView: View {
    let address: String
    @Environment(AppModel.self) private var app
    @State private var repo: Repo?
    @State private var problem: String?

    var body: some View {
        Group {
            if let repo {
                Fetch(id: address, load: { _ in try repo.info() }) { info in
                    RepoContentView(repo: repo, info: info)
                }
            } else if let problem {
                ContentUnavailableView("Couldn't open this", systemImage: "exclamationmark.triangle",
                                       description: Text(problem))
            }
        }
        .navigationTitle(repo?.fullName() ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            guard repo == nil else { return }
            do {
                repo = try app.core.repo(address: address)
                app.opened(address)
            } catch {
                problem = error.reason
            }
        }
    }
}

private struct RepoContentView: View {
    enum Tab { case files, commits, pulls }

    let repo: Repo
    let info: RepoInfo
    @Environment(AppModel.self) private var app
    /// Its clone on this phone, if there is one.
    @State private var clone: String?
    @State private var cloning = false
    @State private var tab = Tab.files
    @State private var branch: String
    @State private var picking = false

    init(repo: Repo, info: RepoInfo) {
        self.repo = repo
        self.info = info
        _branch = State(initialValue: info.defaultBranch)
    }

    var body: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 8) {
                if let description = info.description {
                    Text(description).font(.subheadline).foregroundStyle(.secondary).lineLimit(3)
                }
                Picker("Show", selection: $tab) {
                    Text("Files").tag(Tab.files)
                    Text("Commits").tag(Tab.commits)
                    Text(repo.usesMergeRequests() ? "Merge requests" : "Pull requests").tag(Tab.pulls)
                }
                .pickerStyle(.segmented)
                if tab != .pulls {
                    Button { picking = true } label: {
                        Label(branch, systemImage: "arrow.triangle.branch").lineLimit(1)
                    }
                    .accessibilityLabel("Branch: \(branch)")
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding([.horizontal, .bottom])
            switch tab {
            case .files: FolderView(repo: repo, branch: branch, path: "")
            case .commits: CommitsView(repo: repo, branch: branch)
            case .pulls: PullsView(repo: repo)
            }
        }
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if let clone {
                    Button("Open the clone", systemImage: "iphone") { app.showClone(clone) }
                } else {
                    Button("Clone", systemImage: "square.and.arrow.down") { cloning = true }
                }
                if let url = webURL(info.webUrl) {
                    Link(destination: url) { Label("Open in browser", systemImage: "safari") }
                }
            }
        }
        // Again when coming back to this tab: it may have been deleted.
        .task(id: app.tab) {
            let core = app.core
            clone = try? await offMain { core.cloneOf(repo: repo) }
        }
        .sheet(isPresented: $cloning) { CloningView(repo: repo) }
        .sheet(isPresented: $picking) { BranchPicker(repo: repo, branch: $branch) }
    }
}

struct BranchPicker: View {
    let repo: Repo
    @Binding var branch: String
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    /// Found on the forge, beyond the ones listed.
    @State private var found: [String] = []

    var body: some View {
        NavigationStack {
            Fetch(id: 0, load: { _ in try repo.branches() }) { list in
                let listed = list.names.filter {
                    query.isEmpty || $0.localizedCaseInsensitiveContains(query)
                }
                List {
                    ForEach(listed + found.filter { !listed.contains($0) }, id: \.self) { name in
                        Button {
                            branch = name
                            dismiss()
                        } label: {
                            HStack {
                                Text(name).foregroundStyle(Color.primary)
                                Spacer()
                                if name == branch { Image(systemName: "checkmark") }
                            }
                        }
                    }
                    if list.more && query.isEmpty {
                        Text("There are more. Search to find them.").foregroundStyle(.secondary)
                    }
                }
                .task(id: query) { await search(list.more) }
            }
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always))
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .navigationTitle("Branches")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Cancel") { dismiss() } }
        }
    }

    private func search(_ more: Bool) async {
        found = []
        guard more, !query.isEmpty else { return }
        // Wait for a pause in typing. A newer query cancels this one.
        guard (try? await Task.sleep(for: .milliseconds(400))) != nil else { return }
        let query = query
        let names = try? await offMain { try repo.searchBranches(query: query) }
        if !Task.isCancelled { found = names ?? [] }
    }
}
