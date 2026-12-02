//! Forge-neutral types for a pull request's conversation and reviews.

/// One thing someone wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub author: String,
    /// When, as the forge reports it (RFC 3339), for sorting.
    pub created: String,
    /// As written (Markdown). Empty for e.g. a bare approval.
    pub body: String,
}

impl Note {
    /// `YYYY-MM-DD`.
    pub fn date(&self) -> &str {
        self.created.get(..10).unwrap_or_default()
    }
}

/// What a submitted review said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    /// An approval or change request that no longer counts.
    Dismissed,
}

/// Where in the diff a thread is attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub path: String,
    /// `None` when it's on the whole file, or the line is gone (outdated).
    pub line: Option<u32>,
    /// `line` counts in the old version of the file (a removed line).
    pub old_side: bool,
}

/// A part of the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Comment(Note),
    Review {
        note: Note,
        state: ReviewState,
    },
    /// Comments on a line of the diff: the first, then its replies.
    Thread {
        /// What the forge calls it, to reply to.
        id: String,
        anchor: Anchor,
        resolved: bool,
        notes: Vec<Note>,
    },
}

impl Entry {
    fn created(&self) -> &str {
        match self {
            Entry::Comment(n) | Entry::Review { note: n, .. } => &n.created,
            Entry::Thread { notes, .. } => notes.first().map_or("", |n| &n.created),
        }
    }
}

/// A pull request's comments, reviews and diff threads, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Conversation {
    pub entries: Vec<Entry>,
    /// There's more on the forge than was loaded.
    pub truncated: bool,
}

impl Conversation {
    pub(crate) fn new(mut entries: Vec<Entry>, truncated: bool) -> Self {
        entries.sort_by(|a, b| a.created().cmp(b.created()));
        Self { entries, truncated }
    }

    /// Threads on `path`'s diff.
    pub fn threads<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries
            .iter()
            .filter(move |e| matches!(e, Entry::Thread { anchor, .. } if anchor.path == path))
    }
}

/// A line of a pull request's diff to comment on. A removed line only has
/// an old number, an added one only a new number, a context line both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRef {
    pub path: String,
    /// Its path before, if it was renamed.
    pub old_path: Option<String>,
    pub old: Option<u32>,
    pub new: Option<u32>,
}

impl LineRef {
    /// The same line as a thread's anchor.
    pub fn anchor(&self) -> Anchor {
        Anchor {
            path: self.path.clone(),
            line: self.new.or(self.old),
            old_side: self.new.is_none(),
        }
    }
}

/// What to say about a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Just a comment.
    Comment,
    Approve,
    RequestChanges,
}

impl Verdict {
    /// Forges refuse these without any text.
    pub fn needs_body(self) -> bool {
        self != Verdict::Approve
    }
}
