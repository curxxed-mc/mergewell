import SwiftUI

struct PullsView: View {
    let repo: Repo

    var body: some View {
        Fetch(id: 0, load: { _ in try repo.pullRequests() }) { pulls in
            List(pulls, id: \.number) { pull in
                NavigationLink(value: RepoPlace.pull(repo, pull)) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(pull.title).font(.headline).lineLimit(3)
                        HStack {
                            Text("\(repo.label(pull.number)) by \(pull.author) · \(pull.updated)")
                            if pull.draft { Badge(text: "Draft", color: .gray) }
                        }
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    }
                }
            }
            .listStyle(.plain)
            .overlay {
                if pulls.isEmpty {
                    ContentUnavailableView("No open \(repo.pullNoun)s", systemImage: "checkmark.circle")
                }
            }
        }
    }
}

/// An open pull request: what's on screen, and what's being written about it.
@MainActor @Observable
final class PullModel {
    /// What a comment is being written on.
    enum Target: Identifiable, Hashable {
        case line(LineRef)
        case thread(DiffThread)
        case review

        /// The same after a reload, so what was written isn't lost.
        var id: String {
            switch self {
            case .line(let l): "line \(l.path) \(l.old ?? 0) \(l.new ?? 0)"
            case .thread(let t): "thread \(t.id)"
            case .review: "review"
            }
        }
    }

    let repo: Repo
    private(set) var pull: PullRequest
    private(set) var checks: [Check] = []
    private(set) var checksStatus: ChecksStatus?
    private(set) var files: [FileDiff]?
    private(set) var conversation: Conversation?
    /// The commit whose diff is on screen. Reviews and merges are for this one.
    private(set) var seen: String?
    /// Merged or closed from here.
    private(set) var finished: String?
    private(set) var busy = false
    var problem: String?
    var drafts: [String: String] = [:]
    /// Which load is the latest, so a slower, older one doesn't replace it.
    private var load = 0

    init(repo: Repo, pull: PullRequest) {
        self.repo = repo
        self.pull = pull
    }

    /// Someone pushed since the diff was loaded.
    var moved: Bool { seen != nil && seen != pull.headSha }
    var canAct: Bool { !busy && finished == nil && seen != nil && !moved }

    /// Everything, afresh.
    func reload() async {
        guard finished == nil else { return }
        load += 1
        let (this, repo, number) = (load, repo, pull.number)
        problem = nil
        do {
            // The commit is read before the diff. If there's a push in between
            // the diff is newer than `seen`, and acting on it gets refused.
            let status = try await offMain { try repo.pullStatus(number: number) }
            guard this == load else { return }
            show(status)
            async let files = offMain { try repo.pullFiles(number: number) }
            async let talk = offMain { try repo.conversation(number: number) }
            let loaded = try await (files, talk)
            guard this == load else { return }
            self.files = loaded.0
            conversation = loaded.1
            seen = status.pull.headSha
        } catch {
            if this == load { problem = error.reason }
        }
    }

    /// Only the checks, and whether there are new commits.
    func refreshStatus() async {
        let (this, repo, number) = (load, repo, pull.number)
        if let status = try? await offMain({ try repo.pullStatus(number: number) }), this == load {
            show(status)
        }
    }

    private func show(_ status: PullStatus) {
        pull = status.pull
        checks = status.checks
        checksStatus = status.status
    }

    /// Sends what was written. Keeps it if that fails.
    func send(_ target: Target, verdict: Verdict) async -> String? {
        guard let seen, !busy else { return "Still loading. Try again in a moment." }
        let (repo, number, body) = (repo, pull.number, drafts[target.id] ?? "")
        busy = true
        defer { busy = false }
        do {
            try await offMain {
                switch target {
                case .line(let line):
                    try repo.commentOnLine(number: number, seen: seen, line: line, body: body)
                case .thread(let thread):
                    try repo.reply(number: number, seen: seen, thread: thread, body: body)
                case .review:
                    try repo.submitReview(number: number, seen: seen, verdict: verdict, body: body)
                }
            }
        } catch {
            if case AppError.Changed = error { await refreshStatus() }
            return error.reason
        }
        drafts[target.id] = nil
        if let talk = try? await offMain({ try repo.conversation(number: number) }) {
            conversation = talk
        }
        return nil
    }

    func merge(_ method: MergeMethod, deleteBranch: Bool, anyway: Bool) async -> String? {
        guard let seen else { return "Still loading. Try again in a moment." }
        let (repo, number) = (repo, pull.number)
        return await act {
            let outcome = try repo.merge(
                number: number, seen: seen, method: method, deleteBranch: deleteBranch, anyway: anyway)
            return switch outcome {
            case .merged: "Merged."
            case .branchKept(let reason): "Merged, but the branch couldn't be deleted: \(reason)"
            }
        }
    }

    func close() async -> String? {
        let (repo, number) = (repo, pull.number)
        return await act {
            try repo.close(number: number)
            return "Closed without merging."
        }
    }

    func markReady() async {
        let (repo, number) = (repo, pull.number)
        busy = true
        defer { busy = false }
        do {
            try await offMain { try repo.markReady(number: number) }
            await refreshStatus()
        } catch {
            problem = error.reason
        }
    }

    private func act(_ work: @escaping @Sendable () throws -> String) async -> String? {
        guard !busy else { return nil }
        busy = true
        defer { busy = false }
        do {
            finished = try await offMain(work)
            return nil
        } catch {
            await refreshStatus()
            return error.reason
        }
    }
}
