//! Plain copies of the shared types, in shapes UniFFI can pass to Swift.

use mergewell_forge as forge;
use mergewell_git as local;
use mergewell_model as model;

/// Anything that went wrong, with text to show the user.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AppError {
    /// The Keychain refused to save, read or delete a token.
    #[error("{reason}")]
    Keychain { reason: String },
    /// The pull request isn't as it was when it was opened.
    #[error("{reason}")]
    Changed { reason: String },
    /// CI hasn't passed, and the user hasn't said to merge regardless.
    #[error("{reason}")]
    ChecksNotPassed { reason: String },
    /// Deleting this branch would lose commits, unless the user says to.
    #[error("{reason}")]
    Unmerged { reason: String },
    /// Uncommitted changes would be overwritten. Nothing was done.
    #[error("{reason}")]
    InTheWay { reason: String },
    /// Logins are synced on this GitHub account already.
    #[error("{reason}")]
    AlreadySyncing { reason: String },
    #[error("{reason}")]
    Failed { reason: String },
}

impl AppError {
    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self::Failed {
            reason: reason.into(),
        }
    }
}

impl From<forge::ForgeError> for AppError {
    fn from(e: forge::ForgeError) -> Self {
        let reason = e.to_string();
        match e {
            forge::ForgeError::Keyring(_) => Self::Keychain { reason },
            forge::ForgeError::AlreadySyncing(_) => Self::AlreadySyncing { reason },
            // The desktop's advice about GITHUB_TOKEN is no use on a phone.
            forge::ForgeError::RateLimited { host, signed_in } => Self::failed(if signed_in {
                format!("{host} rate limit reached; try again later")
            } else {
                format!("{host} rate limit reached; signing in raises it")
            }),
            _ => Self::Failed { reason },
        }
    }
}

impl From<local::Error> for AppError {
    fn from(e: local::Error) -> Self {
        let reason = e.to_string();
        match e {
            local::Error::Unmerged { .. } => Self::Unmerged { reason },
            local::Error::InTheWay(_) => Self::InTheWay { reason },
            _ => Self::Failed { reason },
        }
    }
}

/// Copies a fieldless enum both ways.
macro_rules! mirror_enum {
    ($(#[$doc:meta])* $name:ident = $theirs:path { $($variant:ident),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
        pub enum $name { $($variant),+ }

        impl From<$theirs> for $name {
            fn from(v: $theirs) -> Self {
                use $theirs as Theirs;
                match v { $(Theirs::$variant => Self::$variant),+ }
            }
        }

        impl From<$name> for $theirs {
            fn from(v: $name) -> Self {
                use $theirs as Theirs;
                match v { $($name::$variant => Theirs::$variant),+ }
            }
        }
    };
}

mirror_enum!(
    ForgeKind = forge::ForgeKind {
        GitHub,
        GitLab,
        Forgejo
    }
);
mirror_enum!(
    MergeMethod = forge::MergeMethod {
        Merge,
        Squash,
        Rebase
    }
);
mirror_enum!(
    Verdict = forge::Verdict {
        Comment,
        Approve,
        RequestChanges
    }
);
mirror_enum!(
    CheckState = forge::CheckState {
        Pending,
        Passed,
        Failed,
        Skipped
    }
);
mirror_enum!(
    ChecksStatus = forge::ChecksStatus {
        None,
        Pending,
        Failed,
        Passed
    }
);
mirror_enum!(
    ReviewState = forge::ReviewState {
        Approved,
        ChangesRequested,
        Commented,
        Dismissed
    }
);
mirror_enum!(
    EntryKind = forge::EntryKind {
        Dir,
        Submodule,
        File
    }
);
mirror_enum!(
    DiffStatus = model::DiffStatus {
        Added,
        Modified,
        Deleted,
        Renamed,
        Copied
    }
);
mirror_enum!(
    LineKind = model::diff::LineKind {
        Hunk,
        Context,
        Added,
        Removed,
        NoNewline
    }
);

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Account {
    pub kind: ForgeKind,
    pub host: String,
    pub username: String,
}

impl From<&forge::Account> for Account {
    fn from(a: &forge::Account) -> Self {
        Self {
            kind: a.kind.into(),
            host: a.host.clone(),
            username: a.username.clone(),
        }
    }
}

/// One account's repositories, or why they couldn't be listed.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AccountRepos {
    pub account: Account,
    pub repos: Vec<RepoSummary>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct RepoSummary {
    pub full_name: String,
    pub description: Option<String>,
    pub private: bool,
    pub web_url: String,
    /// `YYYY-MM-DD`, or empty.
    pub updated: String,
}

impl From<forge::AccountRepo> for RepoSummary {
    fn from(r: forge::AccountRepo) -> Self {
        Self {
            updated: r.updated_at.get(..10).unwrap_or_default().to_string(),
            full_name: r.full_name,
            description: r.description,
            private: r.private,
            web_url: r.web_url,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct RepoInfo {
    pub full_name: String,
    pub description: Option<String>,
    pub default_branch: String,
    pub stars: u64,
    pub private: bool,
    pub web_url: String,
}

impl From<forge::RepoInfo> for RepoInfo {
    fn from(r: forge::RepoInfo) -> Self {
        Self {
            full_name: r.full_name,
            description: r.description,
            default_branch: r.default_branch,
            stars: r.stars,
            private: r.private,
            web_url: r.web_url,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct BranchList {
    pub names: Vec<String>,
    /// The forge has more: search for them.
    pub more: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
}

impl From<&forge::TreeEntry> for FileEntry {
    fn from(e: &forge::TreeEntry) -> Self {
        Self {
            path: e.path.clone(),
            name: e.name().to_string(),
            kind: e.kind.into(),
            size: e.size,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Folder {
    pub entries: Vec<FileEntry>,
    /// The repository is so big that the forge left files out.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FileContent {
    Text { text: String },
    Binary,
    TooLarge { bytes: u64 },
}

impl From<forge::FileContent> for FileContent {
    fn from(c: forge::FileContent) -> Self {
        match c {
            forge::FileContent::Text(text) => Self::Text { text },
            forge::FileContent::Binary => Self::Binary,
            forge::FileContent::TooLarge(bytes) => Self::TooLarge { bytes },
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Person {
    pub name: String,
    pub email: String,
}

impl From<Person> for model::Person {
    fn from(p: Person) -> Self {
        Self {
            name: p.name,
            email: p.email,
        }
    }
}

impl From<model::Person> for Person {
    fn from(p: model::Person) -> Self {
        Self {
            name: p.name,
            email: p.email,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct CommitSummary {
    pub sha: String,
    pub summary: String,
    pub author: String,
    pub date: String,
}

impl From<forge::CommitSummary> for CommitSummary {
    fn from(c: forge::CommitSummary) -> Self {
        Self {
            sha: c.sha,
            summary: c.summary,
            author: c.author,
            date: c.date,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Commit {
    pub sha: String,
    pub summary: String,
    pub body: String,
    pub author: String,
    pub email: String,
    pub date: String,
    pub coauthors: Vec<Person>,
    pub files: Vec<FileDiff>,
    /// The forge left some files out.
    pub truncated: bool,
    pub web_url: String,
}

impl Commit {
    pub(crate) fn new(c: model::CommitDetail, web_url: String) -> Self {
        Self {
            summary: c.summary().to_string(),
            body: c.body().to_string(),
            coauthors: c.coauthors().into_iter().map(Into::into).collect(),
            sha: c.sha,
            author: c.author,
            email: c.email,
            date: c.date,
            files: c.files.into_iter().map(Into::into).collect(),
            truncated: c.truncated,
            web_url,
        }
    }
}

/// One file's changes. [`diff_lines`] turns `patch` into lines, so a long
/// list of files doesn't cross over to Swift line by line.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: DiffStatus,
    pub additions: u64,
    pub deletions: u64,
    pub binary: bool,
    pub too_large: bool,
    pub patch: Option<String>,
}

impl From<model::FileDiff> for FileDiff {
    fn from(f: model::FileDiff) -> Self {
        Self {
            path: f.path,
            old_path: f.old_path,
            status: f.status.into(),
            additions: f.additions as u64,
            deletions: f.deletions as u64,
            binary: f.binary,
            too_large: f.too_large,
            patch: f.patch,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

/// A patch as numbered lines.
#[uniffi::export]
pub fn diff_lines(patch: &str) -> Vec<DiffLine> {
    model::diff::parse_patch_lines(patch)
        .into_iter()
        .map(|l| DiffLine {
            kind: l.kind.into(),
            old: l.old,
            new: l.new,
            text: l.text,
        })
        .collect()
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub source_branch: String,
    pub target_branch: String,
    pub from_fork: bool,
    pub draft: bool,
    pub updated: String,
    pub web_url: String,
    pub body: String,
    /// The latest commit. Reviews and merges name the one that was looked at.
    pub head_sha: String,
}

impl From<forge::PullRequest> for PullRequest {
    fn from(p: forge::PullRequest) -> Self {
        Self {
            number: p.number,
            title: p.title,
            author: p.author,
            source_branch: p.source_branch,
            target_branch: p.target_branch,
            from_fork: p.from_fork,
            draft: p.draft,
            updated: p.updated,
            web_url: p.web_url,
            body: p.body,
            head_sha: p.head_sha,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub url: Option<String>,
}

/// A pull request as it is now, with its CI checks.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PullStatus {
    pub pull: PullRequest,
    pub checks: Vec<Check>,
    pub status: ChecksStatus,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Note {
    pub author: String,
    pub date: String,
    pub body: String,
}

impl From<forge::Note> for Note {
    fn from(n: forge::Note) -> Self {
        Self {
            date: n.date().to_string(),
            author: n.author,
            body: n.body,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct DiffThread {
    pub id: String,
    pub path: String,
    /// `None` when it's on the whole file, or the line is gone.
    pub line: Option<u32>,
    pub old_side: bool,
    pub resolved: bool,
    pub notes: Vec<Note>,
    pub can_reply: bool,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum ConversationEntry {
    Comment { note: Note },
    Review { note: Note, state: ReviewState },
    Thread { thread: DiffThread },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Conversation {
    pub entries: Vec<ConversationEntry>,
    /// There's more on the forge than was loaded.
    pub truncated: bool,
}

impl Conversation {
    pub(crate) fn new(client: &forge::ForgeClient, c: forge::Conversation) -> Self {
        Self {
            truncated: c.truncated,
            entries: c
                .entries
                .into_iter()
                .map(|e| match e {
                    forge::Entry::Comment(note) => ConversationEntry::Comment { note: note.into() },
                    forge::Entry::Review { note, state } => ConversationEntry::Review {
                        note: note.into(),
                        state: state.into(),
                    },
                    forge::Entry::Thread {
                        id,
                        anchor,
                        resolved,
                        notes,
                    } => ConversationEntry::Thread {
                        thread: DiffThread {
                            can_reply: client.can_reply(&anchor),
                            id,
                            path: anchor.path,
                            line: anchor.line,
                            old_side: anchor.old_side,
                            resolved,
                            notes: notes.into_iter().map(Into::into).collect(),
                        },
                    },
                })
                .collect(),
        }
    }
}

/// A line of a pull request's diff to comment on.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LineRef {
    pub path: String,
    pub old_path: Option<String>,
    pub old: Option<u32>,
    pub new: Option<u32>,
}

impl From<LineRef> for forge::LineRef {
    fn from(l: LineRef) -> Self {
        Self {
            path: l.path,
            old_path: l.old_path,
            old: l.old,
            new: l.new,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum MergeOutcome {
    Merged,
    /// It's merged, but the source branch couldn't be deleted.
    BranchKept {
        reason: String,
    },
}

/// Where a browser sign-in stands.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum SignInStatus {
    /// Ask again after this many seconds.
    Waiting {
        seconds: u64,
    },
    Done {
        account: Account,
    },
}

/// A repository cloned to this device.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CloneInfo {
    /// Its folder.
    pub name: String,
    /// Where it was cloned from, like `github.com/owner/name`.
    pub from: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct TransferProgress {
    pub done: u64,
    /// 0 until it's known.
    pub total: u64,
    pub bytes: u64,
}

impl From<local::Progress> for TransferProgress {
    fn from(p: local::Progress) -> Self {
        Self {
            done: p.done,
            total: p.total,
            bytes: p.bytes,
        }
    }
}

/// Where a clone's checked-out branch stands.
#[derive(Debug, Clone, uniffi::Record)]
pub struct Overview {
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub stashes: u64,
    /// The last commit's message, if it isn't on the server yet.
    pub amendable: Option<CommitMessage>,
    pub undoable: bool,
    /// A merge waiting to be resolved, finished or cancelled.
    pub merging: Option<Merging>,
    /// Another program is in the middle of something here.
    pub unfinished: bool,
}

impl From<local::Overview> for Overview {
    fn from(o: local::Overview) -> Self {
        Self {
            branch: o.branch,
            upstream: o.upstream,
            ahead: o.ahead as u64,
            behind: o.behind as u64,
            stashes: o.stashes as u64,
            amendable: o.amendable.map(Into::into),
            undoable: o.undoable,
            merging: o.merging.map(Into::into),
            unfinished: o.unfinished,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CommitMessage {
    pub summary: String,
    pub description: String,
}

impl From<local::Message> for CommitMessage {
    fn from(m: local::Message) -> Self {
        Self {
            summary: m.summary,
            description: m.description,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct LocalChange {
    pub path: String,
    pub status: DiffStatus,
}

impl From<local::Change> for LocalChange {
    fn from(c: local::Change) -> Self {
        Self {
            path: c.path,
            status: c.status.into(),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct LocalCommit {
    pub commit: CommitSummary,
    pub unpushed: bool,
}

impl From<local::CommitInfo> for LocalCommit {
    fn from(c: local::CommitInfo) -> Self {
        Self {
            commit: CommitSummary {
                sha: c.sha,
                summary: c.summary,
                author: c.author,
                date: c.date,
            },
            unpushed: c.unpushed,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct LocalBranches {
    pub current: Option<String>,
    pub local: Vec<String>,
    /// On the server but not here, like `origin/topic`.
    pub remote: Vec<String>,
}

impl From<local::Branches> for LocalBranches {
    fn from(b: local::Branches) -> Self {
        Self {
            current: b.current,
            local: b.local,
            remote: b.remote,
        }
    }
}

/// What only exists in a clone, and deleting it would lose.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AtRisk {
    pub commits: u64,
    pub changes: u64,
    pub stashes: u64,
}

/// Some of the lines changed in a file.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Part {
    pub path: String,
    /// The patch they were picked from.
    pub shown: String,
    /// Which of its `diff_lines`.
    pub lines: Vec<u32>,
}

impl From<Part> for local::Part {
    fn from(p: Part) -> Self {
        Self {
            path: p.path,
            shown: p.shown,
            lines: p.lines.into_iter().map(|n| n as usize).collect(),
        }
    }
}

/// Uncommitted changes put aside.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct Stash {
    pub id: String,
    pub branch: Option<String>,
    /// What was discarded, or a message. Can be empty.
    pub label: String,
    pub date: String,
    /// A backup of something discarded.
    pub discarded: bool,
}

impl From<local::Stash> for Stash {
    fn from(s: local::Stash) -> Self {
        Self {
            id: s.id,
            branch: s.branch,
            label: s.label,
            date: s.date,
            discarded: s.discarded,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PullResult {
    UpToDate,
    Updated {
        commits: u64,
    },
    Merged {
        commits: u64,
    },
    /// Both sides have new commits, and nothing was changed yet.
    Diverged {
        ahead: u64,
        behind: u64,
    },
    /// Both sides changed the same lines. `Overview::merging` says where.
    Conflicts {
        files: u64,
    },
}

impl From<local::Joined> for PullResult {
    fn from(p: local::Joined) -> Self {
        match p {
            local::Joined::UpToDate => Self::UpToDate,
            local::Joined::Updated { commits } => Self::Updated {
                commits: commits as u64,
            },
            local::Joined::Merged { commits } => Self::Merged {
                commits: commits as u64,
            },
            local::Joined::Diverged { ahead, behind } => Self::Diverged {
                ahead: ahead as u64,
                behind: behind as u64,
            },
            local::Joined::Conflicts { files } => Self::Conflicts {
                files: files as u64,
            },
        }
    }
}

/// A merge that isn't finished.
#[derive(Debug, Clone, uniffi::Record)]
pub struct Merging {
    /// The branch that's coming in.
    pub incoming: String,
    /// Files still to resolve.
    pub conflicts: Vec<String>,
}

impl From<local::Merging> for Merging {
    fn from(m: local::Merging) -> Self {
        Self {
            incoming: m.incoming,
            conflicts: m.conflicts,
        }
    }
}

/// A file both sides changed.
#[derive(Debug, Clone, uniffi::Record)]
pub struct Conflict {
    /// Whether each side still has the file.
    pub mine: bool,
    pub incoming: bool,
    /// Whether it was there before both changes.
    pub base: bool,
    /// `None` if only a whole side can be picked, or it was edited by hand.
    pub regions: Option<Vec<ConflictRegion>>,
    /// Say this when resolving, so that it's about the same text.
    pub version: String,
}

/// Part of a file both sides changed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ConflictRegion {
    Same {
        text: String,
    },
    Clash {
        mine: String,
        /// How it was before both changes, if that's known.
        base: Option<String>,
        incoming: String,
    },
}

impl From<local::Conflict> for Conflict {
    fn from(c: local::Conflict) -> Self {
        let shown = |text: String| text.replace('\r', "");
        let region = |r| match r {
            local::Region::Common(text) => ConflictRegion::Same { text: shown(text) },
            local::Region::Conflict {
                ours, base, theirs, ..
            } => ConflictRegion::Clash {
                mine: shown(ours),
                base: base.map(shown),
                incoming: shown(theirs),
            },
        };
        Self {
            mine: c.mine,
            incoming: c.incoming,
            base: c.base,
            regions: c.regions.map(|r| r.into_iter().map(region).collect()),
            version: c.version,
        }
    }
}

/// How to resolve one conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ConflictPick {
    Mine,
    Incoming,
    MineThenIncoming,
    IncomingThenMine,
}

impl From<ConflictPick> for local::Pick {
    fn from(p: ConflictPick) -> Self {
        match p {
            ConflictPick::Mine => Self::Ours,
            ConflictPick::Incoming => Self::Theirs,
            ConflictPick::MineThenIncoming => Self::OursThenTheirs,
            ConflictPick::IncomingThenMine => Self::TheirsThenOurs,
        }
    }
}

impl From<local::Entry> for FileEntry {
    fn from(e: local::Entry) -> Self {
        Self {
            path: e.path,
            name: e.name,
            kind: match e.kind {
                local::EntryKind::Dir => EntryKind::Dir,
                local::EntryKind::Submodule => EntryKind::Submodule,
                local::EntryKind::File => EntryKind::File,
            },
            size: e.size,
        }
    }
}

impl From<local::Content> for FileContent {
    fn from(c: local::Content) -> Self {
        match c {
            local::Content::Text(text) => Self::Text { text },
            local::Content::Binary => Self::Binary,
            local::Content::TooLarge(bytes) => Self::TooLarge { bytes },
        }
    }
}

/// An account another device signed in to with its browser.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct WaitingLogin {
    pub kind: ForgeKind,
    pub host: String,
    pub username: String,
}

impl From<forge::sync::Waiting> for WaitingLogin {
    fn from(w: forge::sync::Waiting) -> Self {
        Self {
            kind: w.kind.into(),
            host: w.host,
            username: w.username,
        }
    }
}

impl From<WaitingLogin> for forge::sync::Waiting {
    fn from(w: WaitingLogin) -> Self {
        Self {
            kind: w.kind.into(),
            host: w.host,
            username: w.username,
        }
    }
}
