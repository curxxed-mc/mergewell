//! Forge integration for Mergewell: GitHub, GitLab, and Forgejo/Gitea (Codeberg).
//!
//! Every forge implements [`Forge`]. Codeberg runs Forgejo, so one Forgejo
//! implementation covers Codeberg, Gitea and self-hosted Forgejo.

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

pub use accounts::{Account, AccountStore};
pub use browse::{
    CommitSummary, EntryKind, FileContent, MergeMethod, NewPullRequest, PullRequest, RepoInfo,
    Tree, TreeEntry, strip_draft_prefix,
};
pub use client::ForgeClient;
pub use github::GitHubBrowser;
pub use languages::LanguageShare;
pub use remote::{RepoRef, detect, detect_with};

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
    #[error("system keyring: {0}")]
    Keyring(String),
}

/// A repository as listed by a forge's API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRepo {
    /// `owner/name`, or `group/subgroup/name` on GitLab.
    pub full_name: String,
    pub clone_url: String,
    pub private: bool,
}

/// What every forge backend provides.
///
/// Uses `async fn` so backends can do HTTP without blocking the UI. Dispatch
/// across backends goes through the [`AnyForge`] enum rather than `dyn Forge`.
pub trait Forge {
    fn kind(&self) -> ForgeKind;
    fn host(&self) -> &str;
    /// Repositories the signed-in user can access.
    fn list_repositories(&self)
    -> impl Future<Output = Result<Vec<RemoteRepo>, ForgeError>> + Send;
}

macro_rules! stub_forge {
    ($name:ident, $kind:expr, $default_host:literal) => {
        #[derive(Debug, Clone)]
        pub struct $name {
            host: String,
            token: Option<String>,
        }

        impl $name {
            pub fn new(host: impl Into<String>, token: Option<String>) -> Self {
                Self {
                    host: host.into(),
                    token,
                }
            }

            /// The public instance (github.com, gitlab.com, codeberg.org).
            pub fn public(token: Option<String>) -> Self {
                Self::new($default_host, token)
            }

            pub fn is_signed_in(&self) -> bool {
                self.token.is_some()
            }
        }

        impl Forge for $name {
            fn kind(&self) -> ForgeKind {
                $kind
            }

            fn host(&self) -> &str {
                &self.host
            }

            async fn list_repositories(&self) -> Result<Vec<RemoteRepo>, ForgeError> {
                if !self.is_signed_in() {
                    return Err(ForgeError::NotSignedIn(self.host.clone()));
                }
                // TODO: call the forge's REST API.
                Err(ForgeError::NotImplemented($kind))
            }
        }
    };
}

stub_forge!(GitHub, ForgeKind::GitHub, "github.com");
stub_forge!(GitLab, ForgeKind::GitLab, "gitlab.com");
stub_forge!(Forgejo, ForgeKind::Forgejo, "codeberg.org");

/// Any supported forge, for storing a mixed list of signed-in accounts.
#[derive(Debug, Clone)]
pub enum AnyForge {
    GitHub(GitHub),
    GitLab(GitLab),
    Forgejo(Forgejo),
}

impl AnyForge {
    pub fn new(kind: ForgeKind, host: impl Into<String>, token: Option<String>) -> Self {
        match kind {
            ForgeKind::GitHub => Self::GitHub(GitHub::new(host, token)),
            ForgeKind::GitLab => Self::GitLab(GitLab::new(host, token)),
            ForgeKind::Forgejo => Self::Forgejo(Forgejo::new(host, token)),
        }
    }
}

impl Forge for AnyForge {
    fn kind(&self) -> ForgeKind {
        match self {
            Self::GitHub(f) => f.kind(),
            Self::GitLab(f) => f.kind(),
            Self::Forgejo(f) => f.kind(),
        }
    }

    fn host(&self) -> &str {
        match self {
            Self::GitHub(f) => f.host(),
            Self::GitLab(f) => f.host(),
            Self::Forgejo(f) => f.host(),
        }
    }

    async fn list_repositories(&self) -> Result<Vec<RemoteRepo>, ForgeError> {
        match self {
            Self::GitHub(f) => f.list_repositories().await,
            Self::GitLab(f) => f.list_repositories().await,
            Self::Forgejo(f) => f.list_repositories().await,
        }
    }
}
