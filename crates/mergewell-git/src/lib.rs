//! Local Git for iOS, where Mergewell can't run the `git` program.
//!
//! The desktop app uses `mergewell-core`, which does run it, so hooks,
//! signing and SSH work there. Here libgit2 does the work: clone, commit,
//! branches, merges, push and pull, over HTTPS only.

mod files;
mod http;
mod local;
mod merge;
mod part;
mod stash;
mod sync;

pub use files::{Content, Entry, EntryKind};
pub use http::{Credential, Progress, Transfer, host_of};
pub use local::{AtRisk, Branches, Change, CommitInfo, LocalRepo, Message, Overview};
pub use merge::{Conflict, Joined, Merging, Side};
pub use mergewell_model::Person;
pub use mergewell_model::conflict::{Pick, Region};
pub use part::Part;
pub use stash::Stash;
pub use sync::clone;

pub type Result<T> = std::result::Result<T, Error>;

/// Every message is written to be shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", .0.message())]
    Git(#[from] git2::Error),
    #[error("{path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("couldn't reach {host}: {message}")]
    Network { host: String, message: String },
    #[error("{host} refused{}.{said}", if *.signed_in {
        ": your account there may not have access, or its sign-in may have expired"
    } else {
        ". Sign in to it under Accounts first"
    })]
    Refused {
        host: String,
        signed_in: bool,
        /// Empty, or a sentence that starts with a space.
        said: String,
    },
    #[error("Stopped.")]
    Cancelled,
    #[error("Only https:// addresses work here, and this repository's isn't one.")]
    NotHttps,
    /// The user's changes are in the way. Nothing was touched.
    #[error("Your changes to {} would be overwritten. Commit, stash or discard them first.", list(.0))]
    InTheWay(Vec<String>),
    /// The merge has conflicts, and uncommitted changes would get mixed up
    /// with resolving them. Nothing was touched.
    #[error(
        "Both sides changed the same lines, so there's something to resolve. Commit or stash your own changes first, then try again."
    )]
    StashFirst,
    #[error("The server has commits you don't have. Pull first.")]
    PullFirst,
    /// Deleting this branch would lose commits.
    #[error("{commits} of its commits aren't anywhere else.")]
    Unmerged { commits: usize },
    #[error("{0}")]
    Other(String),
}

impl Error {
    pub(crate) fn other(message: impl Into<String>) -> Self {
        Self::Other(message.into())
    }

    pub(crate) fn io(path: impl Into<String>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}

/// `a, b and 3 more`
fn list(paths: &[String]) -> String {
    match paths {
        [] => "some files".into(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

#[cfg(test)]
mod tests;
