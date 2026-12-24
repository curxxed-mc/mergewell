import SwiftUI

/// A repository to open, by its address.
struct RepoLink: Hashable {
    let address: String
}

struct ReposView: View {
    @Environment(AppModel.self) private var app
    @State private var path = NavigationPath()
    @State private var filter = ""
    @State private var opening = false

    var body: some View {
        NavigationStack(path: $path) {
            Group {
                if app.accounts.isEmpty {
                    List { recents }
                        .overlay { if app.recent.isEmpty { welcome } }
                } else {
                    let core = app.core
                    Fetch(id: app.accounts, load: { _ in core.myRepositories() }) { groups in
                        List {
                            if filter.isEmpty { recents }
                            ForEach(groups, id: \.account) { section($0) }
                        }
                    }
                    .searchable(text: $filter, prompt: "Filter your repositories")
                }
            }
            .navigationTitle("Repositories")
            .toolbar {
                Button("Open by address", systemImage: "link") { opening = true }
            }
            .sheet(isPresented: $opening) {
                OpenRepoView { path.append(RepoLink(address: $0)) }
            }
            .navigationDestination(for: RepoLink.self) { RepoView(address: $0.address) }
            .navigationDestination(for: RepoPlace.self) { $0.screen }
        }
    }

    private var welcome: some View {
        ContentUnavailableView {
            Label("No repositories yet", systemImage: "books.vertical")
        } description: {
            Text("Sign in under Accounts to see yours, or open any public one by its address.")
        } actions: {
            Button("Open by address") { opening = true }.buttonStyle(.borderedProminent)
        }
    }

    @ViewBuilder private var recents: some View {
        if !app.recent.isEmpty {
            Section {
                ForEach(app.recent, id: \.self) { address in
                    NavigationLink(value: RepoLink(address: address)) {
                        Text(address.replacingOccurrences(of: "https://", with: ""))
                            .lineLimit(1)
                            .truncationMode(.head)
                    }
                }
            } header: {
                HStack {
                    Text("Recent")
                    Spacer()
                    Button("Clear") { app.clearRecent() }.font(.caption)
                }
            }
        }
    }

    private func section(_ group: AccountRepos) -> some View {
        let repos = group.repos.filter { matches($0) }
        return Section("@\(group.account.username) on \(group.account.host)") {
            if let error = group.error {
                Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            } else if repos.isEmpty {
                Text(filter.isEmpty ? "No repositories" : "None match").foregroundStyle(.secondary)
            }
            ForEach(repos, id: \.webUrl) { repo in
                NavigationLink(value: RepoLink(address: repo.webUrl)) { RepoRow(repo: repo) }
            }
        }
    }

    /// Every word, in the name or the description.
    private func matches(_ repo: RepoSummary) -> Bool {
        filter.split(separator: " ").allSatisfy {
            repo.fullName.localizedCaseInsensitiveContains($0)
                || (repo.description ?? "").localizedCaseInsensitiveContains($0)
        }
    }
}

private struct RepoRow: View {
    let repo: RepoSummary

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Text(repo.fullName).font(.headline)
                if repo.private { Badge(text: "Private", color: .orange) }
            }
            if let description = repo.description {
                Text(description).font(.subheadline).foregroundStyle(.secondary).lineLimit(2)
            }
            if !repo.updated.isEmpty {
                Text("Updated \(repo.updated)").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

struct OpenRepoView: View {
    let open: (String) -> Void
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("codeberg.org/owner/name", text: $address)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .onSubmit(go)
                        .accessibilityIdentifier("address")
                } footer: {
                    Text(problem ?? "A web address, or just owner/name on GitHub.")
                        .foregroundStyle(problem == nil ? Color.secondary : .red)
                }
            }
            .navigationTitle("Open a repository")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Open", action: go).disabled(address.isEmpty)
                }
            }
        }
        .presentationDetents([.medium])
    }

    private func go() {
        do {
            let url = try app.core.repo(address: address).webUrl()
            dismiss()
            open(url)
        } catch {
            problem = error.reason
        }
    }
}
