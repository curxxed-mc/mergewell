//! Forge integration for Mergewell: GitHub, GitLab, and Forgejo/Gitea (Codeberg).
//!
//! [`ForgeClient`] gives one API over all three. Codeberg runs Forgejo, so
//! one Forgejo implementation covers Codeberg, Gitea and self-hosted Forgejo.

pub mod accounts;
pub mod browse;
pub mod client;
pub mod forgejo;
pub mod github;
pub mod gitlab;
mod http;
pub mod languages;
pub mod oauth;
mod remote;
pub mod review;
mod secrets;
pub mod sync;
#[cfg(test)]
mod test_server;

pub use accounts::{Account, AccountStore};
pub use browse::{
    AccountRepo, Check, CheckState, Checks, ChecksStatus, CommitSummary, EntryKind, FileContent,
    MergeMethod, NewPullRequest, PullRequest, RepoInfo, Tree, TreeEntry, strip_draft_prefix,
};
pub use client::ForgeClient;
pub use github::GitHubBrowser;
pub use languages::LanguageShare;
pub use remote::{RepoRef, detect, detect_with};
pub use review::{Anchor, Conversation, Entry, LineRef, Note, ReviewState, Verdict};

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ForgeKind {
    GitHub,
    GitLab,
    /// Forgejo or Gitea, including Codeberg.
    Forgejo,
}

impl fmt::Display for ForgeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("{0} integration is not implemented yet")]
    NotImplemented(ForgeKind),
    #[error("not signed in to {0}")]
    NotSignedIn(String),
    #[error("request to {host} failed: {message}")]
    Request { host: String, message: String },
    #[error("{host} rate limit reached{}", if *signed_in { "" } else { "; signing in (or setting GITHUB_TOKEN) raises it" })]
    RateLimited { host: String, signed_in: bool },
    #[error("repository not found on {host}{}", if *signed_in { "" } else { " (if it's private, you need to sign in)" })]
    NotFound { host: String, signed_in: bool },
    #[cfg_attr(not(target_os = "ios"), error("system keyring: {0}"))]
    #[cfg_attr(target_os = "ios", error("Keychain: {0}"))]
    Keyring(String),
    /// Something about syncing logins, in words for the user.
    #[error("{0}")]
    Sync(String),
    /// There are synced logins on this GitHub account already.
    #[error(
        "@{0} already has synced logins on GitHub. Use the code from a device that syncs, or replace them."
    )]
    AlreadySyncing(String),
}
