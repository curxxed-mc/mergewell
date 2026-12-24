import SwiftUI

struct CommitsView: View {
    let repo: Repo
    let branch: String

    var body: some View {
        Fetch(id: branch, load: { _ in try repo.commits(branch: branch) }) { commits in
            List(commits, id: \.sha) { commit in
                NavigationLink(value: RepoPlace.commit(repo, sha: commit.sha)) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(commit.summary).lineLimit(2)
                        Text("\(commit.author) · \(commit.date) · \(commit.sha.prefix(7))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .listStyle(.plain)
        }
    }
}

struct CommitView: View {
    let sha: String
    let load: @Sendable () throws -> Commit

    var body: some View {
        Fetch(id: sha, load: { [load] _ in try load() }) { commit in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: .sectionHeaders) {
                    header(commit).padding()
                    DiffFiles(files: commit.files)
                }
            }
            .toolbar {
                if let url = webURL(commit.webUrl) {
                    Link(destination: url) { Label("Open in browser", systemImage: "safari") }
                }
            }
        }
        .navigationTitle(String(sha.prefix(7)))
        .navigationBarTitleDisplayMode(.inline)
    }

    private func header(_ commit: Commit) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(commit.summary).font(.headline)
            if !commit.body.isEmpty { Text(commit.body).font(.callout) }
            Text("\(commit.author) <\(commit.email)> on \(commit.date)")
                .font(.caption)
                .foregroundStyle(.secondary)
            ForEach(commit.coauthors, id: \.self) { person in
                Text("With \(person.name)\(person.email.isEmpty ? "" : " <\(person.email)>")")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if commit.truncated {
                Text("This commit is so big that some files aren't listed.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
