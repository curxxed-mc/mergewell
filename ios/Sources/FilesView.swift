import SwiftUI

struct FolderView: View {
    let repo: Repo
    let branch: String
    let path: String

    var body: some View {
        Fetch(id: [branch, path], load: { try repo.folder(branch: branch, path: path, reload: $0) }) {
            folder in
            List {
                if folder.truncated {
                    Text("This repository is so big that some files aren't listed.")
                        .foregroundStyle(.secondary)
                }
                ForEach(folder.entries, id: \.path) { row($0) }
            }
            .listStyle(.plain)
            .overlay {
                if folder.entries.isEmpty {
                    ContentUnavailableView("Nothing here", systemImage: "folder")
                }
            }
        }
    }

    @ViewBuilder private func row(_ entry: FileEntry) -> some View {
        switch entry.kind {
        case .dir:
            NavigationLink(value: RepoPlace.folder(repo, branch: branch, path: entry.path)) {
                Label(entry.name, systemImage: "folder.fill")
            }
        case .file:
            NavigationLink(value: RepoPlace.file(repo, branch: branch, entry: entry)) {
                HStack {
                    Label(entry.name, systemImage: "doc.text")
                    Spacer()
                    if let size = entry.size {
                        Text(Int64(clamping: size), format: .byteCount(style: .file))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        case .submodule:
            Label("\(entry.name) (submodule)", systemImage: "shippingbox")
                .foregroundStyle(.secondary)
        }
    }
}

struct FileView: View {
    let repo: Repo
    let branch: String
    let entry: FileEntry
    @State private var text: String?
    @State private var copied = false

    var body: some View {
        Fetch(id: 0, load: { _ in
            try repo.file(branch: branch, path: entry.path, size: entry.size)
        }) { content in
            switch content {
            case .text(let text):
                CodeText(text: text)
                    .ignoresSafeArea(edges: .bottom)
                    .onAppear { self.text = text }
            case .binary:
                ContentUnavailableView("Not a text file", systemImage: "doc")
            case .tooLarge(let bytes):
                ContentUnavailableView(
                    "Too large to show", systemImage: "doc",
                    description: Text(Int64(clamping: bytes), format: .byteCount(style: .file)))
            }
        }
        .navigationTitle(entry.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let text {
                Button(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
                    UIPasteboard.general.string = text
                    copied = true
                }
            }
        }
    }
}

/// Selectable code. A text view stays fast on files that SwiftUI's `Text`
/// takes seconds to lay out.
struct CodeText: UIViewRepresentable {
    let text: String

    func makeUIView(context: Context) -> UITextView {
        let view = Self.makeView()
        view.accessibilityIdentifier = "code"
        return view
    }

    static func makeView() -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.backgroundColor = .systemBackground
        view.textColor = .label
        view.font = UIFontMetrics(forTextStyle: .footnote)
            .scaledFont(for: .monospacedSystemFont(ofSize: 13, weight: .regular))
        view.adjustsFontForContentSizeCategory = true
        view.textContainerInset = .init(top: 12, left: 8, bottom: 40, right: 8)
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        if view.text != text { view.text = text }
    }
}
