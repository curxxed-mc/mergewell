import SwiftUI

/// What a pull request adds to its diffs: the threads on them, and what
/// happens when a line is tapped.
struct DiffTalk {
    var threads: [DiffThread] = []
    /// `nil` when lines can't be commented on now.
    var comment: ((LineRef) -> Void)?
    var reply: (DiffThread) -> Void = { _ in }
}

/// Picking which changed lines to commit, by their place in the diff.
struct DiffPicks {
    let isPicked: (Int) -> Bool
    let set: ([Int], Bool) -> Void
    let discard: ([Int]) -> Void
}

/// Changed files, each under a header that folds it. Goes in a lazy stack.
struct DiffFiles: View {
    let files: [FileDiff]
    var talk = DiffTalk()
    var picks: DiffPicks?

    var body: some View {
        ForEach(files, id: \.path) { FileDiffSection(file: $0, talk: talk, picks: picks) }
        if files.isEmpty { Text("No files changed").foregroundStyle(.secondary).padding() }
    }
}

private struct FileDiffSection: View {
    let file: FileDiff
    let talk: DiffTalk
    let picks: DiffPicks?
    @State private var open: Bool
    @State private var lines: [DiffLine]

    init(file: FileDiff, talk: DiffTalk, picks: DiffPicks?) {
        self.file = file
        self.talk = talk
        self.picks = picks
        // Long diffs start folded, so the rest can be reached.
        let open = file.additions + file.deletions <= 400
        _open = State(initialValue: open)
        _lines = State(initialValue: open ? file.patch.map { diffLines(patch: $0) } ?? [] : [])
    }

    var body: some View {
        Section {
            if open {
                if let why = nothingToShow {
                    Text(why).font(.callout).foregroundStyle(.secondary).padding()
                }
                ForEach(lines.indices, id: \.self) { i in
                    if let picks, file.patch != nil {
                        PickableRow(lines: lines, at: i, picks: picks)
                    } else {
                        DiffLineRow(line: lines[i], comment: comment(on: lines[i]))
                    }
                    ForEach(threads(on: lines[i]), id: \.id) { thread in
                        ThreadCard(thread: thread, reply: { talk.reply(thread) }).padding(8)
                    }
                }
            }
        } header: {
            header
        }
        .onChange(of: file) { lines = file.patch.map { diffLines(patch: $0) } ?? [] }
    }

    private var header: some View {
        Button {
            if lines.isEmpty, let patch = file.patch { lines = diffLines(patch: patch) }
            open.toggle()
        } label: {
            HStack {
                Image(systemName: "chevron.right").rotationEffect(.degrees(open ? 90 : 0))
                VStack(alignment: .leading) {
                    Text(file.path).font(.footnote.weight(.semibold)).lineLimit(2).truncationMode(.head)
                    if let old = file.oldPath, old != file.path {
                        Text("was \(old)").font(.caption2).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if file.status == .added { Badge(text: "New", color: .green) }
                if file.status == .deleted { Badge(text: "Deleted", color: .red) }
                Text("+\(file.additions)").foregroundStyle(.green)
                Text("−\(file.deletions)").foregroundStyle(.red)
            }
            .font(.footnote)
            .foregroundStyle(Color.primary)
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(.bar)
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(
            "\(file.path), \(file.additions) added, \(file.deletions) removed")
        .accessibilityValue(open ? "Unfolded" : "Folded")
        .accessibilityAddTraits(.isButton)
    }

    private var nothingToShow: String? {
        if file.binary { return "Not a text file" }
        if file.tooLarge { return "Too large: open it in the browser" }
        if file.patch == nil { return file.status == .renamed ? "Only renamed" : "No changes to show" }
        return nil
    }

    private func comment(on line: DiffLine) -> (() -> Void)? {
        guard let comment = talk.comment, [.added, .removed, .context].contains(line.kind) else {
            return nil
        }
        return {
            comment(LineRef(path: file.path, oldPath: file.oldPath, old: line.old, new: line.new))
        }
    }

    private func threads(on line: DiffLine) -> [DiffThread] {
        talk.threads.filter { thread in
            guard thread.path == file.path, let at = thread.line else { return false }
            // An unchanged line has both numbers: only count the thread's side.
            return thread.oldSide ? line.old == at && line.kind != .added
                : line.new == at && line.kind != .removed
        }
    }
}

/// A line with a checkmark if it's a change. A part's header has one for all
/// of its changes.
private struct PickableRow: View {
    let lines: [DiffLine]
    let at: Int
    let picks: DiffPicks

    var body: some View {
        let about = changes
        let picked = about.filter(picks.isPicked).count
        let isPart = lines[at].kind == .hunk
        HStack(spacing: 0) {
            Group {
                if about.isEmpty {
                    Color.clear.frame(height: 1)
                } else {
                    Image(systemName: picked == about.count ? "checkmark.circle.fill"
                          : picked == 0 ? "circle" : "minus.circle.fill")
                        .foregroundStyle(picked == 0 ? Color.secondary : .accentColor)
                        .accessibilityHidden(true)
                }
            }
            .font(isPart ? .body : .caption)
            .frame(width: 30)
            DiffLineRow(line: lines[at], comment: nil,
                        discard: isPart || about.isEmpty ? nil : { picks.discard(about) })
                .opacity(about.isEmpty || picked > 0 ? 1 : 0.45)
            if isPart {
                Menu("Part", systemImage: "ellipsis.circle") {
                    Button("Commit this part", systemImage: "checkmark.circle") { picks.set(about, true) }
                    Button("Leave this part out", systemImage: "circle") { picks.set(about, false) }
                    Button("Discard this part", systemImage: "arrow.uturn.backward", role: .destructive) {
                        picks.discard(about)
                    }
                }
                .labelStyle(.iconOnly)
                .font(.body)
                .padding(.horizontal, 10)
            }
        }
        .frame(minHeight: isPart ? 36 : nil)
        .contentShape(Rectangle())
        .onTapGesture { if !about.isEmpty { picks.set(about, picked < about.count) } }
        .accessibilityElement(children: isPart ? .contain : .combine)
        .accessibilityAddTraits(about.isEmpty ? [] : .isButton)
        .accessibilityAddTraits(!about.isEmpty && picked == about.count ? .isSelected : [])
    }

    /// The changed lines this row stands for.
    private var changes: [Int] {
        switch lines[at].kind {
        case .added, .removed: return [at]
        case .hunk:
            let end = lines[(at + 1)...].firstIndex { $0.kind == .hunk } ?? lines.endIndex
            return (at + 1..<end).filter { [.added, .removed].contains(lines[$0].kind) }
        default: return []
        }
    }
}

private struct DiffLineRow: View {
    let line: DiffLine
    let comment: (() -> Void)?
    var discard: (() -> Void)?

    var body: some View {
        if let comment {
            row
                .contentShape(Rectangle())
                .onTapGesture(perform: comment)
                .accessibilityAddTraits(.isButton)
                .accessibilityHint("Comments on this line")
        } else {
            row
        }
    }

    private var row: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text((line.new ?? line.old).map(String.init) ?? "")
                .foregroundStyle(.secondary)
                .frame(width: 38, alignment: .trailing)
            Text(mark).frame(width: 9)
            Text(line.text.isEmpty ? " " : line.text)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.system(.caption, design: .monospaced))
        .foregroundStyle(line.kind == .hunk || line.kind == .noNewline ? Color.secondary : .primary)
        .padding(.vertical, 1)
        .padding(.trailing, 8)
        .background(background)
        .contextMenu {
            Button("Copy line", systemImage: "doc.on.doc") { UIPasteboard.general.string = line.text }
            if let discard {
                Button("Discard this line", systemImage: "arrow.uturn.backward", role: .destructive, action: discard)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
    }

    private var mark: String {
        switch line.kind {
        case .added: "+"
        case .removed: "−"
        default: ""
        }
    }

    private var background: Color {
        switch line.kind {
        case .added: .green.opacity(0.16)
        case .removed: .red.opacity(0.16)
        case .hunk: .accentColor.opacity(0.08)
        default: .clear
        }
    }

    private var spoken: String {
        switch line.kind {
        case .added: "Added: \(line.text)"
        case .removed: "Removed: \(line.text)"
        default: line.text
        }
    }
}

/// Comments on a line, oldest first.
struct ThreadCard: View {
    let thread: DiffThread
    let reply: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if thread.resolved { Badge(text: "Resolved", color: .green) }
            ForEach(thread.notes.indices, id: \.self) { NoteView(note: thread.notes[$0]) }
            if thread.canReply {
                Button("Reply", systemImage: "arrowshape.turn.up.left", action: reply).font(.callout)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.background.secondary, in: RoundedRectangle(cornerRadius: 10))
        .overlay { RoundedRectangle(cornerRadius: 10).strokeBorder(.separator) }
    }
}

struct NoteView: View {
    let note: Note

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(note.author).font(.subheadline.weight(.semibold))
                Text(note.date).font(.caption).foregroundStyle(.secondary)
            }
            if !note.body.isEmpty { Text(markdown(note.body)).font(.callout).textSelection(.enabled) }
        }
    }
}
