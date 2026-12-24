import SwiftUI

/// The files that differ from the last commit, and committing them.
struct ChangesView: View {
    @Bindable var model: LocalModel
    @State private var committing = false
    @State private var discarding: String?

    var body: some View {
        if let merging = model.overview.merging {
            MergingView(model: model, merging: merging)
        } else {
            changes
        }
    }

    private var changes: some View {
        List {
            if model.overview.stashes > 0 {
                NavigationLink(value: LocalPlace.stashes(model)) {
                    Label("Stashes", systemImage: "tray.full").badge(Int(model.overview.stashes))
                }
            }
            ForEach(model.changes, id: \.path, content: row)
        }
        .listStyle(.plain)
        .overlay {
            if model.changes.isEmpty {
                ContentUnavailableView(
                    "No changes", systemImage: "checkmark.circle",
                    description: Text("Edit something under Files and it shows up here."))
                    .allowsHitTesting(false)
            }
        }
        .refreshable {
            // Also finds out what there is to pull.
            _ = await model.sync { repo, transfer in try repo.fetch(transfer: transfer) }
        }
        .safeAreaInset(edge: .bottom) {
            if !model.changes.isEmpty {
                let picked = model.changes.count - model.skipped.count
                HStack {
                    Button("Stash", action: stash)
                        .buttonStyle(.bordered)
                        .disabled(model.busy || model.overview.unfinished)
                    Button { committing = true } label: {
                        Text("Commit \(count(UInt64(picked), "file"))").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(picked == 0 || model.busy || model.overview.unfinished)
                }
                .controlSize(.large)
                .padding()
            }
        }
        .sheet(isPresented: $committing) { CommitFormView(model: model) }
        .discardAlert($discarding, model: model) {}
    }

    private func stash() {
        Task {
            if await model.run({ try $0.stash() }) != nil {
                model.note = "Put aside. Bring it back under Stashes."
            }
        }
    }

    private func row(_ change: LocalChange) -> some View {
        HStack {
            let picked = !model.skipped.contains(change.path)
            let partly = model.parts[change.path] != nil
            Button {
                if picked { model.skipped.insert(change.path) } else { model.skipped.remove(change.path) }
            } label: {
                Image(systemName: !picked ? "circle" : partly ? "minus.circle.fill" : "checkmark.circle.fill")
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
                    if picked && partly { Badge(text: "Some lines", color: .accentColor) }
                    StatusBadge(status: change.status)
                }
            }
        }
        .swipeActions {
            Button("Discard") { discarding = change.path }.tint(.red)
        }
    }
}

struct StatusBadge: View {
    let status: DiffStatus

    var body: some View {
        switch status {
        case .added: Badge(text: "New", color: .green)
        case .deleted: Badge(text: "Deleted", color: .red)
        default: EmptyView()
        }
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
            Text("\(path) goes back to how it was in the last commit. If it's new, it's deleted. Your changes are kept under Stashes.")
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
                    DiffFiles(files: files, picks: files.first.flatMap(picks))
                }
            }
            // The lines were picked from an older version of this.
            .onChange(of: files.first?.patch, initial: true) { _, patch in
                if let part = model.parts[path], part.shown != patch { model.parts[path] = nil }
            }
        }
        .navigationTitle(path.split(separator: "/").last.map(String.init) ?? path)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if !model.overview.blocked {
                    Button("Discard", systemImage: "arrow.uturn.backward") { discarding = path }
                }
                if model.changes.contains(where: { $0.path == path && $0.status != .deleted }) {
                    NavigationLink("Edit", value: LocalPlace.file(model, path: path))
                }
            }
        }
        .discardAlert($discarding, model: model) { dismiss() }
        .safeAreaInset(edge: .bottom) {
            if let problem = model.problem {
                Text(problem).font(.callout).foregroundStyle(.red)
                    .padding().frame(maxWidth: .infinity).background(.bar)
            }
        }
    }

    private func picks(_ file: FileDiff) -> DiffPicks? {
        guard let patch = file.patch, !model.busy, !model.overview.blocked else { return nil }
        let (model, path) = (model, path)
        let part = model.parts[path].flatMap { $0.shown == patch ? $0 : nil }
        let picked = part.map { Set($0.lines) }
        let none = model.skipped.contains(path)
        return DiffPicks(
            isPicked: { !none && picked?.contains(UInt32($0)) != false },
            set: { lines, on in
                let all = Set(diffLines(patch: patch).enumerated()
                    .filter { [.added, .removed].contains($0.element.kind) }.map { UInt32($0.offset) })
                let these = Set(lines.map(UInt32.init))
                let before = none ? [] : picked ?? all
                let now = on ? before.union(these) : before.subtracting(these)
                if now.isEmpty { model.skipped.insert(path) } else { model.skipped.remove(path) }
                model.parts[path] = now.isEmpty || now == all
                    ? nil : Part(path: path, shown: patch, lines: now.sorted())
            },
            discard: { lines in
                let part = Part(path: path, shown: patch, lines: lines.map(UInt32.init))
                Task {
                    if await model.run({ try $0.discardLines(part: part) }) != nil {
                        model.note = "Discarded. It's kept under Stashes."
                        if !model.changes.contains(where: { $0.path == path }) { dismiss() }
                    }
                }
            })
    }
}

/// Changes that were put aside or discarded.
struct StashesView: View {
    let model: LocalModel

    var body: some View {
        let repo = model.repo
        Fetch(id: model.version, keepsOld: true, load: { _ in try repo.stashes() }) { stashes in
            List(stashes, id: \.id) { stash in
                NavigationLink(value: LocalPlace.stash(model, stash)) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(stash.title).lineLimit(2)
                        HStack {
                            Text(stash.date).font(.caption).foregroundStyle(.secondary)
                            if stash.discarded { Badge(text: "Discarded", color: .orange) }
                        }
                    }
                }
            }
            .listStyle(.plain)
            .overlay {
                if stashes.isEmpty { ContentUnavailableView("No stashes", systemImage: "tray") }
            }
        }
        .navigationTitle("Stashes")
        .navigationBarTitleDisplayMode(.inline)
    }
}

struct StashView: View {
    let model: LocalModel
    let stash: Stash
    @Environment(\.dismiss) private var dismiss
    @State private var deleting = false

    var body: some View {
        let (repo, stash) = (model.repo, stash)
        Fetch(id: stash.id, load: { _ in try repo.stashDiff(id: stash.id) }) { files in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: .sectionHeaders) {
                    DiffFiles(files: files)
                }
            }
        }
        .navigationTitle(stash.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            Button("Delete", systemImage: "trash") { deleting = true }
        }
        .safeAreaInset(edge: .bottom) {
            VStack(spacing: 10) {
                if let problem = model.problem { Text(problem).font(.callout).foregroundStyle(.red) }
                Button {
                    go(saying: "Your changes are back") { try $0.restoreStash(id: stash.id) }
                } label: {
                    Text("Bring back").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(model.busy)
            }
            .padding()
            .background(.bar)
        }
        .onAppear { model.problem = nil }
        .alert("Delete this stash?", isPresented: $deleting) {
            Button("Delete", role: .destructive) {
                go(saying: "Stash deleted") { try $0.dropStash(id: stash.id) }
            }
        } message: {
            Text("The changes in it are lost. This can't be undone.")
        }
    }

    private func go(saying note: String, _ work: @escaping @Sendable (LocalRepo) throws -> Void) {
        Task {
            if await model.run(work) != nil {
                model.note = note
                dismiss()
            }
        }
    }
}

extension Stash {
    var title: String {
        if !label.isEmpty { return label }
        return "Changes on \(branch ?? "no branch")"
    }
}

/// Makes a commit, or changes the last one.
struct CommitFormView: View {
    let model: LocalModel
    /// Only change what the last commit says, leaving the changes alone.
    var onlyMessage = false
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var summary = ""
    @State private var description = ""
    @State private var author = Person(name: "", email: "")
    @State private var problem: String?
    @State private var amending = false
    /// What was typed before switching to the last commit's message.
    @State private var typed = CommitMessage(summary: "", description: "")

    var body: some View {
        NavigationStack {
            Form {
                if !onlyMessage, model.overview.amendable != nil {
                    Section {
                        Toggle("Add to the last commit", isOn: $amending)
                    } footer: {
                        Text("Changes the last commit instead of making a new one. It isn't on the server yet.")
                    }
                }
                Section {
                    TextField("Summary", text: $summary).accessibilityIdentifier("summary")
                    TextField("Description (optional)", text: $description, axis: .vertical)
                        .lineLimit(3...8)
                } footer: {
                    if let problem { Text(problem).foregroundStyle(.red) }
                }
                AuthorFields(model: model, author: $author)
            }
            .navigationTitle(amending ? "Change last commit" : "Commit to \(model.overview.branch ?? "no branch")")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button(amending ? "Save" : "Commit", action: commit)
                        .disabled(summary.isEmpty || author.name.isEmpty || author.email.isEmpty || model.busy)
                }
            }
            .onAppear {
                if onlyMessage {
                    amending = true
                } else if let draft = model.draft {
                    (summary, description) = (draft.summary, draft.description)
                }
            }
            .onChange(of: amending) { _, on in
                let next: CommitMessage
                if on {
                    typed = CommitMessage(summary: summary, description: description)
                    next = model.overview.amendable ?? typed
                } else {
                    next = typed
                }
                (summary, description) = (next.summary, next.description)
            }
        }
    }

    private func commit() {
        let picked = onlyMessage ? [] : model.changes.map(\.path).filter { !model.skipped.contains($0) }
        let amending = amending
        let parts = picked.compactMap { model.parts[$0] }
        let paths = picked.filter { model.parts[$0] == nil }
        let (summary, description, author) = (summary, description, author)
        Task {
            let done = await model.run {
                if amending {
                    return try $0.amend(
                        paths: paths, parts: parts, summary: summary, description: description, committer: author)
                }
                return try $0.commit(paths: paths, parts: parts, summary: summary, description: description, author: author)
            }
            if done == nil {
                problem = model.problem
                return
            }
            app.setAuthor(author, for: model.host)
            if !onlyMessage { model.parts = [:] }
            if !amending { model.draft = nil }
            model.note = amending ? "Last commit changed" : "Committed. Push to put it on the server."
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
    /// What was waiting for this.
    var then: (@MainActor () -> Void)?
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
                            if then == nil { model.note = "Saved. Now try that again." }
                            dismiss()
                            then?()
                        }
                        .disabled(author.name.isEmpty || author.email.isEmpty)
                    }
                }
        }
        .presentationDetents([.medium])
    }
}
