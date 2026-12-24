//! One read-only browsing API over GitHub, GitLab and Forgejo/Gitea, so the
//! app doesn't care which forge a repository lives on.

use mergewell_model::{CommitDetail, FileDiff};

use crate::browse::{
    AccountRepo, Checks, CommitSummary, FileContent, MergeMethod, NewPullRequest, PullRequest,
    RepoInfo, Tree,
};
use crate::forgejo::ForgejoBrowser;
use crate::github::GitHubBrowser;
use crate::gitlab::GitLabBrowser;
use crate::languages::{self, LanguageShare};
use crate::review::{Anchor, Conversation, LineRef, Verdict};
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

    /// Repositories the signed-in account can access, most recently
    /// changed first. Fails with [`ForgeError::NotSignedIn`] without a token.
    pub fn my_repositories(&self) -> Result<Vec<AccountRepo>, ForgeError> {
        let mut repos = match self {
            Self::GitHub(c) => c.my_repositories(),
            Self::GitLab(c) => c.my_repositories(),
            Self::Forgejo(c) => c.my_repositories(),
        }?;
        // Forges sort by slightly different things; RFC 3339 UTC strings
        // compare correctly as text.
        repos.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(repos)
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

    /// The CI checks on a pull request's latest commit.
    pub fn checks(&self, r: &RepoRef, pr: &PullRequest) -> Result<Checks, ForgeError> {
        match self {
            Self::GitHub(c) => c.checks(&r.owner, &r.name, &pr.head_sha),
            Self::GitLab(c) => c.checks(&r.full_name(), pr.number),
            Self::Forgejo(c) => c.checks(&r.owner, &r.name, &pr.head_sha),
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

    /// A pull request's comments, reviews and diff threads.
    pub fn conversation(&self, r: &RepoRef, number: u64) -> Result<Conversation, ForgeError> {
        match self {
            Self::GitHub(c) => c.conversation(&r.owner, &r.name, number),
            Self::GitLab(c) => c.conversation(&r.full_name(), number),
            Self::Forgejo(c) => c.conversation(&r.owner, &r.name, number),
        }
    }

    /// Comments on or reviews a pull request. A review is for `sha`, the
    /// commit that was looked at.
    pub fn submit_review(
        &self,
        r: &RepoRef,
        number: u64,
        sha: &str,
        verdict: Verdict,
        body: &str,
    ) -> Result<(), ForgeError> {
        match self {
            Self::GitHub(c) => c.submit_review(&r.owner, &r.name, number, sha, verdict, body),
            Self::GitLab(c) => c.submit_review(&r.full_name(), number, sha, verdict, body),
            Self::Forgejo(c) => c.submit_review(&r.owner, &r.name, number, sha, verdict, body),
        }
    }

    /// Adds to a diff thread. `sha` is the commit that was looked at.
    pub fn reply(
        &self,
        r: &RepoRef,
        number: u64,
        sha: &str,
        thread: &str,
        anchor: &Anchor,
        body: &str,
    ) -> Result<(), ForgeError> {
        match self {
            Self::GitHub(c) => c.reply(&r.owner, &r.name, number, thread, body),
            Self::GitLab(c) => c.reply(&r.full_name(), number, thread, body),
            // Forgejo has no threads to reply to, only comments on a line.
            Self::Forgejo(c) => {
                let line = anchor.line.ok_or_else(|| ForgeError::Request {
                    host: r.host.clone(),
                    message: "this thread's line is gone, so it can't be replied to here".into(),
                })?;
                let (old, new) = if anchor.old_side {
                    (Some(line), None)
                } else {
                    (None, Some(line))
                };
                let line = LineRef {
                    path: anchor.path.clone(),
                    old_path: None,
                    old,
                    new,
                };
                c.comment_on_line(&r.owner, &r.name, number, sha, &line, body)
            }
        }
    }

    /// Whether [`ForgeClient::reply`] can work on a thread there.
    pub fn can_reply(&self, anchor: &Anchor) -> bool {
        !matches!(self, Self::Forgejo(_)) || anchor.line.is_some()
    }

    /// Starts a thread on a line of the diff at `sha`, the commit that was
    /// looked at.
    pub fn comment_on_line(
        &self,
        r: &RepoRef,
        number: u64,
        sha: &str,
        line: &LineRef,
        body: &str,
    ) -> Result<(), ForgeError> {
        if line.anchor().line.is_none() {
            return Err(ForgeError::Request {
                host: r.host.clone(),
                message: "that isn't a line of the diff".into(),
            });
        }
        match self {
            Self::GitHub(c) => c.comment_on_line(&r.owner, &r.name, number, sha, line, body),
            Self::GitLab(c) => c.comment_on_line(&r.full_name(), number, sha, line, body),
            Self::Forgejo(c) => c.comment_on_line(&r.owner, &r.name, number, sha, line, body),
        }
    }

    /// What this forge's API lets you say. GitLab has no plain way to
    /// request changes.
    pub fn verdicts(&self) -> &'static [Verdict] {
        match self {
            Self::GitLab(_) => &[Verdict::Comment, Verdict::Approve],
            _ => &[Verdict::Comment, Verdict::Approve, Verdict::RequestChanges],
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

#[cfg(test)]
mod tests {
    use super::ForgeClient;
    use crate::AccountStore;

    /// Lists repos for each account you're signed in to in Mergewell.
    /// `cargo test -p mergewell-forge lists_my_repositories -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn lists_my_repositories() {
        let store = AccountStore::load(AccountStore::default_path());
        assert!(!store.accounts().is_empty(), "sign in to an account first");
        for account in store.accounts() {
            let client = ForgeClient::new(account.kind, &account.host, account.token().ok());
            match client.my_repositories() {
                Ok(repos) => {
                    println!("{}: {} repos", account.host, repos.len());
                    for r in repos.iter().take(3) {
                        println!("  {} {} {}", r.full_name, r.updated_at, r.clone_url);
                    }
                    assert!(repos.iter().all(|r| r.clone_url.starts_with("https://")));
                    assert!(
                        repos.windows(2).all(|w| w[0].updated_at >= w[1].updated_at),
                        "{} isn't newest first",
                        account.host
                    );
                }
                Err(e) => println!("{}: error: {e}", account.host),
            }
        }
    }

    /// Busy public conversations (read-only), with your accounts.
    /// `cargo test -p mergewell-forge reads_conversations -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_conversations() {
        use crate::{Entry, ForgeKind, GitHubBrowser};
        let store = AccountStore::load(AccountStore::default_path());
        let token = |kind| {
            let account = store.accounts().iter().find(|a| a.kind == kind)?;
            account.token().ok()
        };
        let mut clients = vec![
            (
                ForgeClient::GitHub(GitHubBrowser::from_env()),
                "https://github.com/rust-lang/rust",
                166510,
            ),
            (
                ForgeClient::new(ForgeKind::Forgejo, "codeberg.org", None),
                "https://codeberg.org/forgejo/forgejo",
                4767,
            ),
        ];
        match token(ForgeKind::GitLab) {
            Some(t) => clients.push((
                ForgeClient::new(ForgeKind::GitLab, "gitlab.com", Some(t)),
                "https://gitlab.com/gitlab-org/gitlab-shell",
                1000,
            )),
            None => println!("no GitLab account: skipped"),
        }
        for (client, url, number) in clients {
            let c = client
                .conversation(&crate::detect(url).unwrap(), number)
                .unwrap_or_else(|e| panic!("{url}: {e}"));
            let count = |f: fn(&Entry) -> bool| c.entries.iter().filter(|e| f(e)).count();
            println!(
                "{url}: {} comments, {} reviews, {} threads, truncated: {}",
                count(|e| matches!(e, Entry::Comment(_))),
                count(|e| matches!(e, Entry::Review { .. })),
                count(|e| matches!(e, Entry::Thread { .. })),
                c.truncated
            );
            assert!(!c.entries.is_empty(), "{url}");
        }
    }

    /// CI checks on real forges, with your signed-in accounts.
    /// `cargo test -p mergewell-forge reads_ci_checks -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_ci_checks() {
        use crate::{CheckState, ChecksStatus, RepoRef};
        let store = AccountStore::load(AccountStore::default_path());
        for account in store.accounts() {
            let client = ForgeClient::new(account.kind, &account.host, account.token().ok());
            match account.kind {
                // This repo's own PR #1: its CI "check" job passed.
                crate::ForgeKind::GitHub => {
                    let ForgeClient::GitHub(gh) = &client else {
                        unreachable!()
                    };
                    let checks = gh
                        .checks(
                            "curxxed-mc",
                            "mergewell",
                            "e31cd166749f69932ceb6b1d8646a57fe8d0eec9",
                        )
                        .unwrap();
                    println!("github: {checks:?}");
                    assert!(
                        checks
                            .checks
                            .iter()
                            .any(|c| c.name == "check" && c.state == CheckState::Passed)
                    );
                    assert_eq!(checks.status(), ChecksStatus::Passed);
                }
                // Whatever merge requests are open: the call must work.
                crate::ForgeKind::GitLab => {
                    for repo in client.my_repositories().unwrap() {
                        let Some(r) = crate::detect(&repo.web_url) else {
                            continue;
                        };
                        let r: RepoRef = r;
                        for pr in client.pull_requests(&r).unwrap_or_default() {
                            let checks = client.checks(&r, &pr).unwrap();
                            println!("gitlab !{}: {:?} {:?}", pr.number, checks.status(), checks);
                        }
                    }
                }
                crate::ForgeKind::Forgejo => {}
            }
        }
    }
}
