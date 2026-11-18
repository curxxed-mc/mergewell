//! One read-only browsing API over GitHub, GitLab and Forgejo/Gitea, so the
//! app doesn't care which forge a repository lives on.

use mergewell_core::{CommitDetail, FileDiff};

use crate::browse::{
    CommitSummary, FileContent, MergeMethod, NewPullRequest, PullRequest, RepoInfo, Tree,
};
use crate::forgejo::ForgejoBrowser;
use crate::github::GitHubBrowser;
use crate::gitlab::GitLabBrowser;
use crate::languages::{self, LanguageShare};
use crate::{ForgeError, ForgeKind, RepoRef};

#[derive(Clone)]
pub enum ForgeClient {
    GitHub(GitHubBrowser),
    GitLab(GitLabBrowser),
    Forgejo(ForgejoBrowser),
}

impl std::fmt::Debug for ForgeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GitHub(_) => "ForgeClient::GitHub",
            Self::GitLab(_) => "ForgeClient::GitLab",
            Self::Forgejo(_) => "ForgeClient::Forgejo",
        })
    }
}

impl ForgeClient {
    /// A client for `kind` at `host`, signed in with `token` if given.
    /// For github.com without a token, prefer [`GitHubBrowser::from_env`].
    pub fn new(kind: ForgeKind, host: &str, token: Option<String>) -> Self {
        match kind {
            ForgeKind::GitHub => Self::GitHub(GitHubBrowser::new(token)),
            ForgeKind::GitLab => Self::GitLab(GitLabBrowser::new(host, token)),
            ForgeKind::Forgejo => Self::Forgejo(ForgejoBrowser::new(host, token)),
        }
    }

    pub fn repo(&self, r: &RepoRef) -> Result<RepoInfo, ForgeError> {
        match self {
            Self::GitHub(c) => c.repo(&r.owner, &r.name),
            Self::GitLab(c) => c.repo(&r.full_name()),
            Self::Forgejo(c) => c.repo(&r.owner, &r.name),
        }
    }

    /// Up to ~100 branches, and whether the forge has more.
    pub fn branches(&self, r: &RepoRef) -> Result<(Vec<String>, bool), ForgeError> {
        match self {
            Self::GitHub(c) => c.branches(&r.owner, &r.name),
            Self::GitLab(c) => c.branches(&r.full_name()),
            Self::Forgejo(c) => c.branches(&r.owner, &r.name),
        }
    }

    /// Branches matching `query` beyond the listed ones (up to 50).
    /// GitHub matches the start of the name; GitLab and Forgejo match anywhere.
    pub fn search_branches(&self, r: &RepoRef, query: &str) -> Result<Vec<String>, ForgeError> {
        match self {
            Self::GitHub(c) => c.search_branches(&r.owner, &r.name, query),
            Self::GitLab(c) => c.search_branches(&r.full_name(), query),
            Self::Forgejo(c) => c.search_branches(&r.owner, &r.name, query),
        }
    }

    pub fn tree(&self, r: &RepoRef, branch: &str) -> Result<Tree, ForgeError> {
        match self {
            Self::GitHub(c) => c.tree(&r.owner, &r.name, branch),
            Self::GitLab(c) => c.tree(&r.full_name(), branch),
            Self::Forgejo(c) => c.tree(&r.owner, &r.name, branch),
        }
    }

    pub fn commits(&self, r: &RepoRef, branch: &str) -> Result<Vec<CommitSummary>, ForgeError> {
        match self {
            Self::GitHub(c) => c.commits(&r.owner, &r.name, branch),
            Self::GitLab(c) => c.commits(&r.full_name(), branch),
            Self::Forgejo(c) => c.commits(&r.owner, &r.name, branch),
        }
    }

    pub fn commit(&self, r: &RepoRef, sha: &str) -> Result<CommitDetail, ForgeError> {
        match self {
            Self::GitHub(c) => c.commit(&r.owner, &r.name, sha),
            Self::GitLab(c) => c.commit(&r.full_name(), sha),
            Self::Forgejo(c) => c.commit(&r.owner, &r.name, sha),
        }
    }

    /// `size` comes from the tree, when known, to skip downloading big files.
    pub fn file(
        &self,
        r: &RepoRef,
        branch: &str,
        path: &str,
        size: Option<u64>,
    ) -> Result<FileContent, ForgeError> {
        match self {
            Self::GitHub(c) => c.file(&r.owner, &r.name, branch, path, size),
            Self::GitLab(c) => c.file(&r.full_name(), branch, path),
            Self::Forgejo(c) => c.file(&r.owner, &r.name, branch, path, size),
        }
    }

    pub fn pull_requests(&self, r: &RepoRef) -> Result<Vec<PullRequest>, ForgeError> {
        match self {
            Self::GitHub(c) => c.pull_requests(&r.owner, &r.name),
            Self::GitLab(c) => c.pull_requests(&r.full_name()),
            Self::Forgejo(c) => c.pull_requests(&r.owner, &r.name),
        }
    }

    pub fn pull_request_files(
        &self,
        r: &RepoRef,
        number: u64,
    ) -> Result<Vec<FileDiff>, ForgeError> {
        match self {
            Self::GitHub(c) => c.pull_request_files(&r.owner, &r.name, number),
            Self::GitLab(c) => c.pull_request_files(&r.full_name(), number),
            Self::Forgejo(c) => c.pull_request_files(&r.owner, &r.name, number),
        }
    }

    pub fn create_pull_request(
        &self,
        r: &RepoRef,
        new: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        match self {
            Self::GitHub(c) => c.create_pull_request(&r.owner, &r.name, new),
            Self::GitLab(c) => c.create_pull_request(&r.full_name(), new),
            Self::Forgejo(c) => c.create_pull_request(&r.owner, &r.name, new),
        }
    }

    pub fn mark_ready(&self, r: &RepoRef, pr: &PullRequest) -> Result<(), ForgeError> {
        match self {
            Self::GitHub(c) => c.mark_ready(pr),
            Self::GitLab(c) => c.mark_ready(&r.full_name(), pr),
            Self::Forgejo(c) => c.mark_ready(&r.owner, &r.name, pr),
        }
    }

    pub fn merge_pull_request(
        &self,
        r: &RepoRef,
        pr: &PullRequest,
        method: MergeMethod,
        delete_branch: bool,
    ) -> Result<(), ForgeError> {
        match self {
            Self::GitHub(c) => c.merge_pull_request(&r.owner, &r.name, pr, method, delete_branch),
            Self::GitLab(c) => c.merge_pull_request(&r.full_name(), pr, method, delete_branch),
            Self::Forgejo(c) => c.merge_pull_request(&r.owner, &r.name, pr, method, delete_branch),
        }
    }

    pub fn close_pull_request(&self, r: &RepoRef, number: u64) -> Result<(), ForgeError> {
        match self {
            Self::GitHub(c) => c.close_pull_request(&r.owner, &r.name, number),
            Self::GitLab(c) => c.close_pull_request(&r.full_name(), number),
            Self::Forgejo(c) => c.close_pull_request(&r.owner, &r.name, number),
        }
    }

    /// Merge methods this forge lets Mergewell choose. GitLab applies the
    /// project's own method (merge commit or fast-forward), optionally squashed.
    pub fn merge_methods(&self) -> &'static [MergeMethod] {
        match self {
            Self::GitLab(_) => &[MergeMethod::Merge, MergeMethod::Squash],
            _ => &[MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
        }
    }

    /// The ref to fetch for a pull request's latest commit.
    pub fn pull_request_ref(&self, number: u64) -> String {
        match self {
            Self::GitLab(_) => format!("refs/merge-requests/{number}/head"),
            _ => format!("refs/pull/{number}/head"),
        }
    }

    /// What this forge calls them.
    pub fn pull_request_noun(&self) -> &'static str {
        match self {
            Self::GitLab(_) => "merge request",
            _ => "pull request",
        }
    }

    /// Language breakdown: from the tree's file sizes where the forge gives
    /// them (consistent vendored/prose rules), else the forge's own stats.
    pub fn languages(&self, r: &RepoRef, tree: &Tree) -> Vec<LanguageShare> {
        match self {
            Self::GitLab(c) => c.languages(&r.full_name()).unwrap_or_default(),
            _ => languages::breakdown(tree),
        }
    }
}
