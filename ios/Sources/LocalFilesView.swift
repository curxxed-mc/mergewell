import SwiftUI

/// A folder of a clone, as it is on the phone.
struct LocalFolderView: View {
    let model: LocalModel
    let path: String
    @State private var naming = false
    @State private var newName = ""
    @State private var deleting: String?

    var body: some View {
        let (repo, path) = (model.repo, path)
        Fetch(id: model.version, keepsOld: true, load: { _ in try repo.folder(path: path) }) { entries in
            List(entries, id: \.path) { row($0) }
                .listStyle(.plain)
                .overlay {
                    if entries.isEmpty { ContentUnavailableView("Nothing here", systemImage: "folder") }
                }
        }
        .navigationTitle(path.split(separator: "/").last.map(String.init) ?? model.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            Button("New file", systemImage: "doc.badge.plus") { naming = true }.disabled(model.busy)
        }
        .alert("New file", isPresented: $naming) {
            TextField("notes.md", text: $newName)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            Button("Cancel", role: .cancel) {}
            Button("Create") {
                let file = path.isEmpty ? newName : "\(path)/\(newName)"
                newName = ""
                Task { await model.run { try $0.createFile(path: file) } }
            }
        } message: {
            Text(model.problem ?? "A / in the name makes a folder.")
        }
        .alert(
            "Delete this file?",
            isPresented: .init(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { file in
            Button("Delete", role: .destructive) {
                Task { await model.run { try $0.deleteFile(path: file) } }
            }
        } message: {
            Text("\($0) can be brought back under Changes only if it was committed before.")
        }
    }

    @ViewBuilder private func row(_ entry: FileEntry) -> some View {
        switch entry.kind {
        case .dir:
            NavigationLink(value: LocalPlace.folder(model, path: entry.path)) {
                Label(entry.name, systemImage: "folder.fill")
            }
        case .file:
            NavigationLink(value: LocalPlace.file(model, path: entry.path)) {
                HStack {
                    Label(entry.name, systemImage: "doc.text")
                    Spacer()
                    if model.changes.contains(where: { $0.path == entry.path }) {
                        Badge(text: "Changed", color: .orange)
                    }
                }
            }
            .swipeActions { Button("Delete") { deleting = entry.path }.tint(.red) }
        case .submodule:
            Label("\(entry.name) (submodule)", systemImage: "shippingbox").foregroundStyle(.secondary)
        }
    }
}

struct EditorView: View {
    let model: LocalModel
    let path: String

    var body: some View {
        let (repo, path) = (model.repo, path)
        Fetch(id: path, load: { _ in try repo.file(path: path) }) { content in
            switch content {
            case .text(let text): EditorContentView(model: model, path: path, text: text)
            case .binary: ContentUnavailableView("Not a text file", systemImage: "doc")
            case .tooLarge(let bytes):
                ContentUnavailableView(
                    "Too large to open", systemImage: "doc",
                    description: Text(Int64(clamping: bytes), format: .byteCount(style: .file)))
            }
        }
        .navigationTitle(path.split(separator: "/").last.map(String.init) ?? path)
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct EditorContentView: View {
    let model: LocalModel
    let path: String
    /// As it is in the file.
    @State private var saved: String
    @State private var text: String
    @State private var problem: String?
    @State private var leaving = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase

    init(model: LocalModel, path: String, text: String) {
        self.model = model
        self.path = path
        _saved = State(initialValue: text)
        _text = State(initialValue: text)
    }

    var body: some View {
        VStack(spacing: 0) {
            if let problem { Text(problem).font(.callout).foregroundStyle(.red).padding() }
            CodeEditor(text: $text)
        }
        .navigationBarBackButtonHidden(text != saved)
        .toolbar {
            if text != saved {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { leaving = true } }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Save") {
                    if save() { Task { await model.refresh() } }
                }
                .disabled(text == saved)
            }
        }
        .alert("Leave without saving?", isPresented: $leaving) {
            Button("Don't save", role: .destructive) { dismiss() }
            Button("Keep editing", role: .cancel) {}
        }
        // iOS can close an app in the background without telling it.
        .onChange(of: phase) { _, now in
            if now == .background, text != saved { save() }
        }
    }

    /// On the main thread, so it's finished before iOS suspends the app. The
    /// file is at most a megabyte.
    @discardableResult
    private func save() -> Bool {
        do {
            try model.repo.saveFile(path: path, seen: saved, text: text)
            saved = text
            problem = nil
            return true
        } catch {
            problem = error.reason
            return false
        }
    }
}

/// A plain text view: it stays fast on long files, and doesn't "correct"
/// quotes and dashes in code.
private struct CodeEditor: UIViewRepresentable {
    @Binding var text: String

    func makeUIView(context: Context) -> UITextView {
        let view = CodeText.makeView()
        view.isEditable = true
        view.delegate = context.coordinator
        view.autocorrectionType = .no
        view.autocapitalizationType = .none
        view.spellCheckingType = .no
        view.smartQuotesType = .no
        view.smartDashesType = .no
        view.smartInsertDeleteType = .no
        view.keyboardDismissMode = .interactive
        view.accessibilityIdentifier = "editor"
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        context.coordinator.text = $text
        if view.text != text { view.text = text }
    }

    func makeCoordinator() -> Coordinator { Coordinator(text: $text) }

    final class Coordinator: NSObject, UITextViewDelegate {
        var text: Binding<String>
        init(text: Binding<String>) { self.text = text }
        func textViewDidChange(_ view: UITextView) { text.wrappedValue = view.text }
    }
}
