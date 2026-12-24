import SwiftUI

/// The files that differ from the last commit, and committing them.
struct ChangesView: View {
    @Bindable var model: LocalModel
    @State private var committing = false
    @State private var discarding: String?

    var body: some View {
        List(model.changes, id: \.path) { change in
            HStack {
                let picked = !model.skipped.contains(change.path)
                Button {
                    if picked { model.skipped.insert(change.path) } else { model.skipped.remove(change.path) }
                } label: {
                    Image(systemName: picked ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(picked ? Color.accentColor : .secondary)
                        .font(.title3)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("Commit \(change.path)")
                .accessibilityAddTraits(picked ? .isSelected : [])
                NavigationLink(value: LocalPlace.change(model, path: change.path)) {
                    HStack {
                        Text(change.path).lineLimit(2).truncationMode(.head)
                        Spacer()
                        switch change.status {
                        case .added: Badge(text: "New", color: .green)
                        case .deleted: Badge(text: "Deleted", color: .red)
                        default: EmptyView()
                        }
                    }
                }
            }
            .swipeActions {
                Button("Discard") { discarding = change.path }.tint(.red)
            }
        }
        .listStyle(.plain)
        .overlay {
            if model.changes.isEmpty {
                ContentUnavailableView(
                    "No changes", systemImage: "checkmark.circle",
                    description: Text("Edit something under Files and it shows up here."))
            }
        }
        .refreshable {
            // Also finds out what there is to pull.
            _ = await model.sync { repo, transfer in try repo.fetch(transfer: transfer) }
        }
        .safeAreaInset(edge: .bottom) {
            if !model.changes.isEmpty {
                let picked = model.changes.count - model.skipped.count
                Button { committing = true } label: {
                    Text("Commit \(count(UInt64(picked), "file"))").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(picked == 0 || model.busy || model.overview.unfinished)
                .padding()
            }
        }
        .sheet(isPresented: $committing) { CommitFormView(model: model) }
        .discardAlert($discarding, model: model) {}
    }
}

extension View {
    /// Asks before undoing the changes to a file.
    func discardAlert(
        _ path: Binding<String?>, model: LocalModel, then: @escaping @MainActor () -> Void
    ) -> some View {
        alert(
            "Discard your changes?",
            isPresented: .init(get: { path.wrappedValue != nil }, set: { if !$0 { path.wrappedValue = nil } }),
            presenting: path.wrappedValue
        ) { path in
            Button("Discard", role: .destructive) {
                Task { if await model.run({ try $0.discard(path: path) }) != nil { then() } }
            }
        } message: { path in
            Text("\(path) goes back to how it was in the last commit. If it's new, it's deleted. This can't be undone.")
        }
    }
}

/// What was changed in one file.
struct ChangeView: View {
    let model: LocalModel
    let path: String
    @Environment(\.dismiss) private var dismiss
    @State private var discarding: String?

    var body: some View {
        let (repo, path) = (model.repo, path)
        Fetch(id: model.version, keepsOld: true, load: { _ in try repo.changeDiff(path: path) }) { files in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: .sectionHeaders) {
                    DiffFiles(files: files)
                }
            }
        }
        .navigationTitle(path.split(separator: "/").last.map(String.init) ?? path)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button("Discard", systemImage: "arrow.uturn.backward") { discarding = path }
                if model.changes.contains(where: { $0.path == path && $0.status != .deleted }) {
                    NavigationLink("Edit", value: LocalPlace.file(model, path: path))
                }
            }
        }
        .discardAlert($discarding, model: model) { dismiss() }
    }
}

private struct CommitFormView: View {
    let model: LocalModel
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var summary = ""
    @State private var description = ""
    @State private var author = Person(name: "", email: "")
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Summary", text: $summary).accessibilityIdentifier("summary")
                    TextField("Description (optional)", text: $description, axis: .vertical)
                        .lineLimit(3...8)
                } footer: {
                    if let problem { Text(problem).foregroundStyle(.red) }
                }
                AuthorFields(model: model, author: $author)
            }
            .navigationTitle("Commit to \(model.overview.branch ?? "no branch")")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Commit", action: commit)
                        .disabled(summary.isEmpty || author.name.isEmpty || author.email.isEmpty || model.busy)
                }
            }
        }
    }

    private func commit() {
        let paths = model.changes.map(\.path).filter { !model.skipped.contains($0) }
        let (summary, description, author) = (summary, description, author)
        Task {
            let done = await model.run {
                try $0.commit(paths: paths, summary: summary, description: description, author: author)
            }
            if done == nil {
                problem = model.problem
                return
            }
            app.setAuthor(author, for: model.host)
            model.note = "Committed. Push to put it on the server."
            dismiss()
        }
    }
}

/// Who commits are by. Filled in from the account the first time.
private struct AuthorFields: View {
    let model: LocalModel
    @Binding var author: Person
    @Environment(AppModel.self) private var app

    var body: some View {
        Section {
            TextField("Name", text: $author.name).textContentType(.name)
            TextField("Email", text: $author.email)
                .keyboardType(.emailAddress)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("email")
        } header: {
            Text("Commit as")
        } footer: {
            Text("Everyone who can see the repository can see these. The address suggested for your account keeps your real one private.")
        }
        .task {
            if let saved = app.author(for: model.host) {
                author = saved
                return
            }
            let repo = model.repo
            let found = try? await offMain { try repo.suggestedAuthor() }
            // Unless something was typed meanwhile.
            if let found, author.name.isEmpty, author.email.isEmpty { author = found }
        }
    }
}

/// Asks who to merge as, when nothing was committed here yet.
struct AuthorView: View {
    let model: LocalModel
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var author = Person(name: "", email: "")

    var body: some View {
        NavigationStack {
            Form { AuthorFields(model: model, author: $author) }
                .navigationTitle("Your name")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Save") {
                            app.setAuthor(author, for: model.host)
                            model.note = "Saved. Pull again to merge."
                            dismiss()
                        }
                        .disabled(author.name.isEmpty || author.email.isEmpty)
                    }
                }
        }
        .presentationDetents([.medium])
    }
}
