import SwiftUI

/// Runs a call into Rust off the main thread. They block while they wait on
/// the network, so they don't belong on Swift's own few threads either.
func offMain<T: Sendable>(_ work: @escaping @Sendable () throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
        DispatchQueue.global(qos: .userInitiated).async {
            continuation.resume(with: Result { try work() })
        }
    }
}

extension Error {
    /// What to show the user.
    var reason: String {
        switch self as? AppError {
        case .Keychain(let reason):
            "Couldn't use this app's Keychain, where sign-ins are kept. \(reason)"
        case .Changed(let reason), .ChecksNotPassed(let reason), .Unmerged(let reason),
            .InTheWay(let reason), .AlreadySyncing(let reason), .Failed(let reason): reason
        case nil: localizedDescription
        }
    }
}

func isWebAddress(_ url: URL) -> Bool {
    ["http", "https"].contains(url.scheme?.lowercased()) && url.host() != nil
}

/// The address as a link, if it's a web page.
func webURL(_ address: String?) -> URL? {
    address.flatMap(URL.init(string:)).flatMap { isWebAddress($0) ? $0 : nil }
}

/// Inline Markdown (bold, code, links), keeping the line breaks.
func markdown(_ text: String) -> AttributedString {
    let options = AttributedString.MarkdownParsingOptions(
        interpretedSyntax: .inlineOnlyPreservingWhitespace,
        failurePolicy: .returnPartiallyParsedIfPossible)
    return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
}

/// Loads something in the background, then shows it. Loads again when `id`
/// changes; an answer for an older `id` is dropped.
struct Fetch<ID: Hashable, Value: Sendable, Content: View>: View {
    let id: ID
    /// For when an `id` is only a newer version of the same thing: shows the
    /// last answer until the next one is there.
    var keepsOld = false
    /// Told whether the user asked to reload.
    let load: @Sendable (Bool) throws -> Value
    @ViewBuilder let content: (Value) -> Content

    @State private var loaded: (id: ID, value: Value)?
    @State private var failed: (id: ID, reason: String)?

    var body: some View {
        Group {
            if let loaded, loaded.id == id || (keepsOld && failed?.id != id) {
                content(loaded.value)
            } else if let failed, failed.id == id {
                ContentUnavailableView {
                    Label("Couldn't load this", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(failed.reason)
                } actions: {
                    Button("Try again") {
                        self.failed = nil
                        Task { await run(id, reload: true) }
                    }
                    .buttonStyle(.bordered)
                }
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .task(id: id) {
            if loaded?.id != id { await run(id, reload: false) }
        }
        .refreshable { await run(id, reload: true) }
    }

    private func run(_ wanted: ID, reload: Bool) async {
        let load = load
        do {
            let value = try await offMain { try load(reload) }
            guard wanted == id else { return }
            loaded = (wanted, value)
            failed = nil
        } catch {
            guard wanted == id else { return }
            // A failed refresh doesn't take away what's on screen.
            failed = (wanted, error.reason)
        }
    }
}

/// A colour that says what state something is in.
struct Badge: View {
    let text: String
    let color: Color

    var body: some View {
        Text(text)
            .font(.caption.weight(.medium))
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .foregroundStyle(color)
            .background(color.opacity(0.14), in: Capsule())
    }
}
