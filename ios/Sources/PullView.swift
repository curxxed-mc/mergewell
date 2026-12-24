import SwiftUI

struct PullView: View {
    enum Tab { case talk, changes, checks }

    @State private var model: PullModel
    @State private var tab = Tab.talk
    @State private var writing: PullModel.Target?
    @State private var merging = false
    @State private var closing = false

    init(repo: Repo, pull: PullRequest) {
        _model = State(initialValue: PullModel(repo: repo, pull: pull))
    }

    var body: some View {
        VStack(spacing: 0) {
            header.padding([.horizontal, .bottom])
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: .sectionHeaders) {
                    switch tab {
                    case .talk: talk
                    case .changes: changes
                    case .checks: checks
                    }
                }
            }
            .refreshable { await model.reload() }
        }
        .navigationTitle(model.repo.label(model.pull.number))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { actions }
        .task { if model.seen == nil { await model.reload() } }
        // Checks that are still running get looked at again now and then.
        .task(id: model.checksStatus) {
            while model.checksStatus == .pending, !Task.isCancelled {
                guard (try? await Task.sleep(for: .seconds(20))) != nil else { return }
                await model.refreshStatus()
            }
        }
        .sheet(item: $writing) { ComposeView(model: model, target: $0) }
        .sheet(isPresented: $merging) { MergeView(model: model) }
        .confirmationDialog(
            "Close this \(model.repo.pullNoun) without merging it?", isPresented: $closing,
            titleVisibility: .visible
        ) {
            Button("Close it", role: .destructive) {
                Task { if let problem = await model.close() { model.problem = problem } }
            }
        }
    }

    // MARK: The top

    private var header: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(model.pull.title).font(.headline)
            HStack {
                if model.pull.draft { Badge(text: "Draft", color: .gray) }
                ChecksBadge(status: model.checksStatus)
                Text("\(model.pull.sourceBranch) → \(model.pull.targetBranch)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            if let finished = model.finished {
                Label(finished, systemImage: "checkmark.circle.fill").foregroundStyle(.green)
            }
            if let problem = model.problem {
                Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            }
            if model.moved && model.finished == nil {
                HStack {
                    Text("New commits were pushed since you opened this.").font(.callout)
                    Spacer()
                    Button("Reload") { Task { await model.reload() } }.buttonStyle(.bordered)
                }
            }
            Picker("Show", selection: $tab) {
                Text("Conversation").tag(Tab.talk)
                Text("Changes").tag(Tab.changes)
                Text("Checks").tag(Tab.checks)
            }
            .pickerStyle(.segmented)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ToolbarContentBuilder private var actions: some ToolbarContent {
        ToolbarItem(placement: .primaryAction) {
            Menu {
                Button("Review or comment", systemImage: "text.bubble") { writing = .review }
                    .disabled(model.seen == nil || model.finished != nil)
                if model.pull.draft {
                    Button("Mark as ready", systemImage: "checkmark.seal") {
                        Task { await model.markReady() }
                    }
                    .disabled(!model.canAct)
                } else {
                    Button("Merge", systemImage: "arrow.triangle.merge") { merging = true }
                        .disabled(!model.canAct)
                }
                Button("Close", systemImage: "xmark.circle", role: .destructive) { closing = true }
                    .disabled(!model.canAct)
                if let url = webURL(model.pull.webUrl) {
                    Link(destination: url) { Label("Open in browser", systemImage: "safari") }
                }
            } label: {
                Label("Actions", systemImage: "ellipsis.circle")
            }
        }
    }

    // MARK: Tabs

    @ViewBuilder private var talk: some View {
        VStack(alignment: .leading, spacing: 14) {
            NoteView(note: Note(
                author: model.pull.author, date: model.pull.updated,
                body: model.pull.body.isEmpty ? "*No description.*" : model.pull.body))
            Divider()
            if let conversation = model.conversation {
                if conversation.truncated {
                    Text("Only part of this conversation is shown.").foregroundStyle(.secondary)
                }
                ForEach(conversation.entries.indices, id: \.self) { entry(conversation.entries[$0]) }
                if model.finished == nil {
                    Button("Review or comment", systemImage: "text.bubble") { writing = .review }
                        .buttonStyle(.bordered)
                }
            } else {
                loading
            }
        }
        .padding()
    }

    @ViewBuilder private func entry(_ entry: ConversationEntry) -> some View {
        switch entry {
        case .comment(let note):
            NoteView(note: note)
        case .review(let note, let state):
            VStack(alignment: .leading, spacing: 4) {
                switch state {
                case .approved: Badge(text: "Approved", color: .green)
                case .changesRequested: Badge(text: "Changes requested", color: .red)
                case .dismissed: Badge(text: "Dismissed", color: .gray)
                case .commented: Badge(text: "Reviewed", color: .blue)
                }
                NoteView(note: note)
            }
        case .thread(let thread):
            VStack(alignment: .leading, spacing: 6) {
                Text(place(of: thread)).font(.caption).foregroundStyle(.secondary)
                ThreadCard(thread: thread) { writing = .thread(thread) }
            }
        }
    }

    private func place(of thread: DiffThread) -> String {
        thread.line.map { "\(thread.path), line \($0)" } ?? "\(thread.path) (the line has changed since)"
    }

    @ViewBuilder private var changes: some View {
        if let files = model.files {
            let open = model.finished == nil
            if open && !model.moved {
                Text("Tap a line to comment on it.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .padding(.horizontal)
                    .padding(.bottom, 8)
            }
            DiffFiles(files: files, talk: DiffTalk(
                threads: threads,
                comment: open && !model.moved ? { writing = .line($0) } : nil,
                reply: { writing = .thread($0) }))
        } else {
            loading
        }
    }

    private var threads: [DiffThread] {
        (model.conversation?.entries ?? []).compactMap {
            if case .thread(let thread) = $0 { thread } else { nil }
        }
    }

    @ViewBuilder private var checks: some View {
        if model.checksStatus == nil {
            loading
        } else if model.checks.isEmpty {
            Text("No checks ran on this.").foregroundStyle(.secondary).padding()
        }
        ForEach(model.checks.indices, id: \.self) { i in
            let check = model.checks[i]
            HStack {
                CheckIcon(state: check.state)
                Text(check.name)
                Spacer()
                if let url = webURL(check.url) { Link("Details", destination: url) }
            }
            .padding(.horizontal)
            .padding(.vertical, 10)
            Divider()
        }
    }

    @ViewBuilder private var loading: some View {
        // The header says what went wrong, if something did.
        if model.problem == nil { ProgressView().frame(maxWidth: .infinity).padding() }
    }
}

private struct ChecksBadge: View {
    let status: ChecksStatus?

    var body: some View {
        switch status {
        case .some(.passed): Badge(text: "Checks passed", color: .green)
        case .some(.failed): Badge(text: "Checks failed", color: .red)
        case .some(.pending): Badge(text: "Checks running", color: .orange)
        case .some(.none), nil: EmptyView()
        }
    }
}

private struct CheckIcon: View {
    let state: CheckState

    var body: some View {
        switch state {
        case .passed: icon("checkmark.circle.fill", .green, "Passed")
        case .failed: icon("xmark.circle.fill", .red, "Failed")
        case .pending: icon("clock.fill", .orange, "Running")
        case .skipped: icon("minus.circle", .gray, "Skipped")
        }
    }

    private func icon(_ name: String, _ color: Color, _ label: String) -> some View {
        Image(systemName: name).foregroundStyle(color).accessibilityLabel(label)
    }
}

/// Writing a comment, a reply or a review.
struct ComposeView: View {
    let model: PullModel
    let target: PullModel.Target
    @Environment(\.dismiss) private var dismiss
    @State private var verdict = Verdict.comment
    @State private var problem: String?
    @FocusState private var focused: Bool

    private var text: Binding<String> {
        .init(get: { model.drafts[target.id] ?? "" }, set: { model.drafts[target.id] = $0 })
    }

    private var empty: Bool {
        text.wrappedValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private var canSend: Bool {
        if model.busy { return false }
        // Anything but a plain comment is about the commit on screen.
        if verdict != .comment && model.moved { return false }
        return !empty || verdict == .approve
    }

    var body: some View {
        NavigationStack {
            Form {
                if target == .review {
                    Picker("Review", selection: $verdict) {
                        ForEach(model.repo.verdicts(), id: \.self) { Text($0.label).tag($0) }
                    }
                }
                Section {
                    TextEditor(text: text)
                        .frame(minHeight: 160)
                        .focused($focused)
                        .accessibilityIdentifier("comment")
                } footer: {
                    if let problem {
                        Text(problem).foregroundStyle(.red)
                    } else if verdict != .comment && model.moved {
                        Text("New commits were pushed. Reload before reviewing.")
                    } else {
                        Text("Markdown works. What you write is kept if you close this.")
                    }
                }
            }
            .disabled(model.busy)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(model.busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if model.busy { ProgressView() } else { Button("Send", action: send).disabled(!canSend) }
                }
            }
            .onAppear { focused = true }
        }
        // Whether it arrived isn't known until it's done.
        .interactiveDismissDisabled(model.busy)
    }

    private var title: String {
        switch target {
        case .line(let line): "Line \(line.new ?? line.old ?? 0)"
        case .thread: "Reply"
        case .review: "Review"
        }
    }

    private func send() {
        Task {
            problem = await model.send(target, verdict: verdict)
            if problem == nil { dismiss() }
        }
    }
}

extension Verdict {
    var label: String {
        switch self {
        case .comment: "Just comment"
        case .approve: "Approve"
        case .requestChanges: "Request changes"
        }
    }
}

extension MergeMethod {
    var label: String {
        switch self {
        case .merge: "Merge commit"
        case .squash: "Squash and merge"
        case .rebase: "Rebase and merge"
        }
    }
}

struct MergeView: View {
    let model: PullModel
    @Environment(\.dismiss) private var dismiss
    @State private var method = MergeMethod.merge
    @State private var deleteBranch = false
    @State private var problem: String?
    @State private var asking = false

    private var ready: Bool { model.checksStatus == .passed || model.checksStatus == .some(.none) }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent("From", value: model.pull.sourceBranch)
                    LabeledContent("Into", value: model.pull.targetBranch)
                    HStack {
                        Text("Checks")
                        Spacer()
                        if model.checksStatus == .some(.none) {
                            Text("None").foregroundStyle(.secondary)
                        } else {
                            ChecksBadge(status: model.checksStatus)
                        }
                    }
                }
                Section {
                    Picker("How", selection: $method) {
                        ForEach(model.repo.mergeMethods(), id: \.self) { Text($0.label).tag($0) }
                    }
                    if !model.pull.fromFork {
                        Toggle("Delete \(model.pull.sourceBranch) afterwards", isOn: $deleteBranch)
                    }
                } footer: {
                    if model.repo.usesMergeRequests() {
                        Text("GitLab uses the project's own merge method, squashed if you choose so.")
                    }
                }
                Section {
                    if ready {
                        Button("Merge") { merge(anyway: false) }
                    } else {
                        Button("Merge anyway", role: .destructive) { asking = true }
                    }
                } footer: {
                    if let problem {
                        Text(problem).foregroundStyle(.red)
                    } else if !ready {
                        Text("The checks haven't passed.")
                    }
                }
                .disabled(!model.canAct)
            }
            .disabled(model.busy)
            .overlay { if model.busy { ProgressView() } }
            .navigationTitle("Merge \(model.repo.label(model.pull.number))")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Cancel") { dismiss() }.disabled(model.busy) }
            .confirmationDialog(
                "Merge although the checks haven't passed?", isPresented: $asking,
                titleVisibility: .visible
            ) {
                Button("Merge anyway", role: .destructive) { merge(anyway: true) }
            }
        }
        .interactiveDismissDisabled(model.busy)
    }

    private func merge(anyway: Bool) {
        Task {
            problem = await model.merge(method, deleteBranch: deleteBranch, anyway: anyway)
            if problem == nil { dismiss() }
        }
    }
}
