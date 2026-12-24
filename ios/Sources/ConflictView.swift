import SwiftUI

/// What's shown under Changes while a merge isn't finished.
struct MergingView: View {
    let model: LocalModel
    let merging: Merging
    @Environment(AppModel.self) private var app
    @State private var needsAuthor = false

    var body: some View {
        let waiting = Set(merging.conflicts)
        List {
            if !merging.conflicts.isEmpty {
                Section {
                    ForEach(merging.conflicts, id: \.self) { path in
                        NavigationLink(value: LocalPlace.conflict(model, path: path)) {
                            HStack {
                                Text(path).lineLimit(2).truncationMode(.head)
                                Spacer()
                                Badge(text: "Conflict", color: .orange)
                            }
                        }
                    }
                } header: {
                    Text("To resolve")
                } footer: {
                    Text("Both sides changed these. Open each one and pick what to keep.")
                }
            }
            let settled = model.changes.filter { !waiting.contains($0.path) }
            if !settled.isEmpty {
                Section("Ready") {
                    ForEach(settled, id: \.path) { change in
                        NavigationLink(value: LocalPlace.change(model, path: change.path)) {
                            HStack {
                                Text(change.path).lineLimit(2).truncationMode(.head)
                                Spacer()
                                StatusBadge(status: change.status)
                            }
                        }
                    }
                }
            }
        }
        .safeAreaInset(edge: .bottom) {
            Button(action: finish) {
                Text(merging.conflicts.isEmpty
                    ? "Finish merge" : "\(count(UInt64(merging.conflicts.count), "file")) to resolve")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
            .disabled(!merging.conflicts.isEmpty || model.busy)
            .padding()
        }
        .sheet(isPresented: $needsAuthor) { AuthorView(model: model, then: finish) }
    }

    private func finish() {
        guard let author = app.author(for: model.host) else {
            needsAuthor = true
            return
        }
        Task {
            if await model.run({ try $0.finishMerge(author: author) }) != nil {
                model.note = "Merged. Push to share the result."
            }
        }
    }
}

/// A file both sides changed, and picking what to keep of it.
struct ConflictView: View {
    let model: LocalModel
    let path: String
    @Environment(\.dismiss) private var dismiss
    /// By conflict, for the text they were made on.
    @State private var picks: [Int: ConflictPick] = [:]
    @State private var pickedFrom = ""

    var body: some View {
        let (repo, path) = (model.repo, path)
        Group {
            if model.overview.merging?.conflicts.contains(path) == true {
                Fetch(id: model.version, keepsOld: true, load: { _ in try repo.conflict(path: path) }, content: shown)
            } else {
                ContentUnavailableView("Resolved", systemImage: "checkmark.circle")
            }
        }
        .navigationTitle(path.split(separator: "/").last.map(String.init) ?? path)
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { model.problem = nil }
    }

    @ViewBuilder private func shown(_ conflict: Conflict) -> some View {
        if conflict.mine != conflict.incoming {
            keepOrDelete(conflict)
        } else if let regions = conflict.regions {
            choices(regions, version: conflict.version)
        } else {
            wholeFile(conflict)
        }
    }

    // MARK: One side doesn't have it

    private func keepOrDelete(_ conflict: Conflict) -> some View {
        ContentUnavailableView {
            Label("Keep this file?", systemImage: "questionmark.folder")
        } description: {
            switch (conflict.base, conflict.mine) {
            case (true, true): Text("You changed \(path), and the incoming side deleted it.")
            case (true, false): Text("You deleted \(path), and the incoming side changed it.")
            case (false, true): Text("Only your side has \(path). The other side may have it under another name.")
            case (false, false): Text("Only the incoming side has \(path). You may have it under another name.")
            }
        } actions: {
            Button("Keep the file") { resolve(mine: conflict.mine) }.buttonStyle(.borderedProminent)
            Button("Delete it", role: .destructive) { resolve(mine: !conflict.mine) }.buttonStyle(.bordered)
            problem
        }
        .disabled(model.busy)
    }

    // MARK: Not text, or edited by hand

    private func wholeFile(_ conflict: Conflict) -> some View {
        ContentUnavailableView {
            Label("Pick a version", systemImage: "doc.on.doc")
        } description: {
            Text("This isn't text, or it has no conflict markers left. Take one side's version of the whole file, or the file as it is now.")
        } actions: {
            Button("Use yours") { resolve(mine: true) }.buttonStyle(.bordered)
            Button("Use incoming") { resolve(mine: false) }.buttonStyle(.bordered)
            Button("Use it as it is now", action: markResolved).buttonStyle(.bordered)
            problem
        }
        .toolbar { edit }
        .disabled(model.busy)
    }

    // MARK: Conflict by conflict

    private func choices(_ regions: [ConflictRegion], version: String) -> some View {
        let clashes = regions.indices.filter { if case .clash = regions[$0] { true } else { false } }
        let picks = pickedFrom == version ? picks : [:]
        let done = clashes.filter { picks[$0] != nil }.count
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 14) {
                ForEach(regions.indices, id: \.self) { at in
                    switch regions[at] {
                    case .same(let text):
                        code(excerpt(text, after: at > 0, before: at + 1 < regions.count), tint: .clear)
                            .foregroundStyle(.secondary)
                    case .clash(let mine, let base, let incoming):
                        clash(
                            number: (clashes.firstIndex(of: at) ?? 0) + 1, of: clashes.count,
                            mine: mine, base: base, incoming: incoming,
                            pick: .init(
                                get: { picks[at] },
                                set: {
                                    if pickedFrom != version { (self.picks, pickedFrom) = ([:], version) }
                                    self.picks[at] = $0
                                }))
                    }
                }
            }
            .padding()
        }
        .toolbar {
            edit
            ToolbarItem(placement: .topBarTrailing) {
                Menu("Whole file", systemImage: "doc.on.doc") {
                    Button("Use yours for the whole file") { resolve(mine: true) }
                    Button("Use incoming for the whole file") { resolve(mine: false) }
                }
            }
        }
        .safeAreaInset(edge: .bottom) {
            VStack(spacing: 8) {
                problem
                Button {
                    let all = clashes.compactMap { picks[$0] }
                    let path = path
                    go { try $0.resolvePicks(path: path, version: version, picks: all) }
                } label: {
                    Text(done == clashes.count ? "Save" : "\(done) of \(clashes.count) picked")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(done < clashes.count || model.busy)
            }
            .padding()
            .background(.bar)
        }
    }

    private func clash(
        number: Int, of total: Int, mine: String, base: String?, incoming: String, pick: Binding<ConflictPick?>
    ) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Conflict \(number) of \(total)").font(.headline)
                Spacer()
                Menu {
                    Button("Both, yours first") { pick.wrappedValue = .mineThenIncoming }
                    Button("Both, incoming first") { pick.wrappedValue = .incomingThenMine }
                } label: {
                    switch pick.wrappedValue {
                    case .mineThenIncoming: Label("Yours, then incoming", systemImage: "checkmark")
                    case .incomingThenMine: Label("Incoming, then yours", systemImage: "checkmark")
                    default: Text("Use both")
                    }
                }
                .accessibilityLabel("Use both for conflict \(number)")
            }
            side("Yours", mine, .green, number: number, picked: pick.wrappedValue.map { $0 != .incoming } ?? false) {
                pick.wrappedValue = .mine
            }
            side("Incoming", incoming, .blue, number: number, picked: pick.wrappedValue.map { $0 != .mine } ?? false) {
                pick.wrappedValue = .incoming
            }
            if let base {
                DisclosureGroup("Before both changes") { code(base, tint: .gray.opacity(0.12)) }
                    .font(.caption)
            }
        }
        .padding(12)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 12))
    }

    /// Tapping a version picks it.
    private func side(
        _ name: String, _ text: String, _ color: Color, number: Int, picked: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 4) {
                Label(name, systemImage: picked ? "checkmark.circle.fill" : "circle")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(color)
                code(text, tint: color.opacity(0.14))
            }
            .overlay(alignment: .bottom) {
                if picked { Rectangle().fill(color).frame(height: 2) }
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Use \(name.lowercased()) for conflict \(number): \(text)")
        .accessibilityAddTraits(picked ? .isSelected : [])
    }

    private func code(_ text: String, tint: Color) -> some View {
        Text(text.isEmpty ? "(nothing)" : text.hasSuffix("\n") ? String(text.dropLast()) : text)
            .font(.footnote.monospaced())
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(tint)
    }

    /// Enough of the unchanged text to see where a conflict is.
    private func excerpt(_ text: String, after: Bool, before: Bool) -> String {
        let shown = 3
        var lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        if lines.last == "" { lines.removeLast() }
        guard lines.count > 2 * shown + 1 else { return text }
        let (head, tail) = (after ? shown : 0, before ? shown : 0)
        let hidden = "… \(lines.count - head - tail) unchanged lines …"
        return (lines.prefix(head) + [Substring(hidden)] + lines.suffix(tail)).joined(separator: "\n")
    }

    // MARK: Shared

    @ToolbarContentBuilder private var edit: some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            NavigationLink("Edit", value: LocalPlace.file(model, path: path))
        }
    }

    @ViewBuilder private var problem: some View {
        if let problem = model.problem { Text(problem).font(.callout).foregroundStyle(.red) }
    }

    private func resolve(mine: Bool) {
        let path = path
        go { try $0.resolveSide(path: path, mine: mine) }
    }

    private func markResolved() {
        let path = path
        go { try $0.markResolved(path: path) }
    }

    /// Goes back if it worked.
    private func go(_ work: @escaping @Sendable (LocalRepo) throws -> Void) {
        Task { if await model.run(work) != nil { dismiss() } }
    }
}
