//! One repository: files, commits and pull requests.

use std::sync::{Arc, Mutex};

use mergewell_forge as forge;
use mergewell_forge::{ForgeClient, RepoRef, Tree};

use crate::app::{Accounts, lock};
use crate::types::*;

#[derive(uniffi::Object)]
pub struct Repo {
    accounts: Arc<Accounts>,
    repo: RepoRef,
    /// The last branch's files, so opening a folder makes no request.
    tree: Mutex<Option<(String, Arc<Tree>)>>,
}

impl Repo {
    pub(crate) fn new(accounts: Arc<Accounts>, repo: RepoRef) -> Self {
        Self {
            accounts,
            repo,
            tree: Mutex::new(None),
        }
    }

    pub(crate) fn clone_url(&self) -> String {
        forge::accounts::clone_url(&self.repo)
    }

    fn client(&self) -> Result<ForgeClient, AppError> {
        self.accounts.client(&self.repo)
    }

    fn files(&self, branch: &str, reload: bool) -> Result<Arc<Tree>, AppError> {
        if !reload
            && let Some((b, tree)) = &*lock(&self.tree)
            && b == branch
        {
            return Ok(tree.clone());
        }
        let tree = Arc::new(self.client()?.tree(&self.repo, branch)?);
        *lock(&self.tree) = Some((branch.to_string(), tree.clone()));
        Ok(tree)
    }

    /// The pull request as it is now.
    fn latest(
        &self,
        client: &ForgeClient,
        number: u64,
    ) -> Result<Option<forge::PullRequest>, AppError> {
        let open = client.pull_requests(&self.repo)?;
        Ok(open.into_iter().find(|p| p.number == number))
    }

    /// The same, if `seen` is still its latest commit.
    fn unchanged(
        &self,
        client: &ForgeClient,
        number: u64,
        seen: &str,
    ) -> Result<forge::PullRequest, AppError> {
        still_at(self.latest(client, number)?, seen)
    }
}

fn still_at(
    latest: Option<forge::PullRequest>,
    seen: &str,
) -> Result<forge::PullRequest, AppError> {
    let pr = latest.ok_or_else(|| AppError::Changed {
        reason: "It's no longer open.".into(),
    })?;
    if pr.head_sha != seen {
        return Err(AppError::Changed {
            reason: "New commits were pushed since you opened it. Reload to see them first.".into(),
        });
    }
    Ok(pr)
}

/// CI has to pass, unless there is none or the user said to merge anyway.
fn may_merge(status: forge::ChecksStatus, anyway: bool) -> Result<(), AppError> {
    let reason = match status {
        forge::ChecksStatus::None | forge::ChecksStatus::Passed => return Ok(()),
        _ if anyway => return Ok(()),
        forge::ChecksStatus::Pending => "Its checks are still running.",
        forge::ChecksStatus::Failed => "Some of its checks failed.",
    };
    Err(AppError::ChecksNotPassed {
        reason: reason.into(),
    })
}

#[uniffi::export]
impl Repo {
    pub fn full_name(&self) -> String {
        self.repo.full_name()
    }

    pub fn host(&self) -> String {
        self.repo.host.clone()
    }

    pub fn web_url(&self) -> String {
        self.repo.web_url()
    }

    /// GitLab says merge request, and writes `!7`.
    pub fn uses_merge_requests(&self) -> bool {
        self.repo.kind == forge::ForgeKind::GitLab
    }

    pub fn info(&self) -> Result<RepoInfo, AppError> {
        Ok(self.client()?.repo(&self.repo)?.into())
    }

    pub fn branches(&self) -> Result<BranchList, AppError> {
        let (names, more) = self.client()?.branches(&self.repo)?;
        Ok(BranchList { names, more })
    }

    pub fn search_branches(&self, query: String) -> Result<Vec<String>, AppError> {
        Ok(self.client()?.search_branches(&self.repo, &query)?)
    }

    /// What's directly in `path` (`""` for the top), folders first.
    pub fn folder(&self, branch: String, path: String, reload: bool) -> Result<Folder, AppError> {
        let tree = self.files(&branch, reload)?;
        Ok(Folder {
            entries: tree.children(&path).into_iter().map(Into::into).collect(),
            truncated: tree.truncated,
        })
    }

    pub fn file(
        &self,
        branch: String,
        path: String,
        size: Option<u64>,
    ) -> Result<FileContent, AppError> {
        Ok(self
            .client()?
            .file(&self.repo, &branch, &path, size)?
            .into())
    }

    /// The latest commits on `branch`.
    pub fn commits(&self, branch: String) -> Result<Vec<CommitSummary>, AppError> {
        let commits = self.client()?.commits(&self.repo, &branch)?;
        Ok(commits.into_iter().map(Into::into).collect())
    }

    pub fn commit(&self, sha: String) -> Result<Commit, AppError> {
        let detail = self.client()?.commit(&self.repo, &sha)?;
        Ok(Commit::new(detail, self.repo.commit_url(&sha)))
    }

    /// Open ones, most recently updated first.
    pub fn pull_requests(&self) -> Result<Vec<PullRequest>, AppError> {
        let open = self.client()?.pull_requests(&self.repo)?;
        Ok(open.into_iter().map(Into::into).collect())
    }

    /// The pull request as it is now, and its CI checks.
    pub fn pull_status(&self, number: u64) -> Result<PullStatus, AppError> {
        let client = self.client()?;
        let pr = self
            .latest(&client, number)?
            .ok_or_else(|| AppError::Changed {
                reason: "It's no longer open.".into(),
            })?;
        let checks = client.checks(&self.repo, &pr)?;
        Ok(PullStatus {
            pull: pr.into(),
            status: checks.status().into(),
            checks: checks
                .checks
                .into_iter()
                .map(|c| Check {
                    name: c.name,
                    state: c.state.into(),
                    url: c.url,
                })
                .collect(),
        })
    }

    pub fn pull_files(&self, number: u64) -> Result<Vec<FileDiff>, AppError> {
        let files = self.client()?.pull_request_files(&self.repo, number)?;
        Ok(files.into_iter().map(Into::into).collect())
    }

    pub fn conversation(&self, number: u64) -> Result<Conversation, AppError> {
        let client = self.client()?;
        let conversation = client.conversation(&self.repo, number)?;
        Ok(Conversation::new(&client, conversation))
    }

    /// What this forge lets you say in a review.
    pub fn verdicts(&self) -> Vec<Verdict> {
        let client = ForgeClient::new(self.repo.kind, &self.repo.host, None);
        client.verdicts().iter().map(|v| (*v).into()).collect()
    }

    pub fn merge_methods(&self) -> Vec<MergeMethod> {
        let client = ForgeClient::new(self.repo.kind, &self.repo.host, None);
        client.merge_methods().iter().map(|m| (*m).into()).collect()
    }

    /// Comments, approves or requests changes. `seen` is the commit that was
    /// looked at; anything but a comment is refused if there are newer ones.
    pub fn submit_review(
        &self,
        number: u64,
        seen: String,
        verdict: Verdict,
        body: String,
    ) -> Result<(), AppError> {
        let verdict: forge::Verdict = verdict.into();
        let body = body.trim();
        if verdict.needs_body() && body.is_empty() {
            return Err(AppError::failed("Write something first."));
        }
        let client = self.client()?;
        if verdict != forge::Verdict::Comment {
            self.unchanged(&client, number, &seen)?;
        }
        Ok(client.submit_review(&self.repo, number, &seen, verdict, body)?)
    }

    /// Starts a thread on a line of the diff at `seen`.
    pub fn comment_on_line(
        &self,
        number: u64,
        seen: String,
        line: LineRef,
        body: String,
    ) -> Result<(), AppError> {
        let client = self.client()?;
        self.unchanged(&client, number, &seen)?;
        Ok(client.comment_on_line(&self.repo, number, &seen, &line.into(), body.trim())?)
    }

    pub fn reply(
        &self,
        number: u64,
        seen: String,
        thread: DiffThread,
        body: String,
    ) -> Result<(), AppError> {
        let anchor = forge::Anchor {
            path: thread.path,
            line: thread.line,
            old_side: thread.old_side,
        };
        Ok(self
            .client()?
            .reply(&self.repo, number, &seen, &thread.id, &anchor, body.trim())?)
    }

    pub fn mark_ready(&self, number: u64) -> Result<(), AppError> {
        let client = self.client()?;
        let pr = self
            .latest(&client, number)?
            .ok_or_else(|| AppError::Changed {
                reason: "It's no longer open.".into(),
            })?;
        Ok(client.mark_ready(&self.repo, &pr)?)
    }

    pub fn close(&self, number: u64) -> Result<(), AppError> {
        Ok(self.client()?.close_pull_request(&self.repo, number)?)
    }

    /// Merges it, if `seen` is still its latest commit and CI has passed
    /// (or `anyway`).
    pub fn merge(
        &self,
        number: u64,
        seen: String,
        method: MergeMethod,
        delete_branch: bool,
        anyway: bool,
    ) -> Result<MergeOutcome, AppError> {
        let client = self.client()?;
        let pr = self.unchanged(&client, number, &seen)?;
        may_merge(client.checks(&self.repo, &pr)?.status(), anyway)?;
        let Err(e) = client.merge_pull_request(&self.repo, &pr, method.into(), delete_branch)
        else {
            return Ok(MergeOutcome::Merged);
        };
        // Deleting the branch is a second request, so a failure there comes
        // after the merge went through. Don't report that as not merged.
        if delete_branch && matches!(self.latest(&client, number), Ok(None)) {
            return Ok(MergeOutcome::BranchKept {
                reason: e.to_string(),
            });
        }
        Err(e.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(head: &str) -> forge::PullRequest {
        forge::PullRequest {
            number: 7,
            title: String::new(),
            author: String::new(),
            source_branch: "topic".into(),
            target_branch: "main".into(),
            from_fork: false,
            draft: false,
            updated: String::new(),
            web_url: String::new(),
            body: String::new(),
            api_id: String::new(),
            head_sha: head.into(),
        }
    }

    #[test]
    fn a_push_or_a_close_since_opening_is_noticed() {
        assert!(still_at(Some(pull("aaa")), "aaa").is_ok());
        for latest in [Some(pull("bbb")), None] {
            assert!(matches!(
                still_at(latest, "aaa"),
                Err(AppError::Changed { .. })
            ));
        }
    }

    #[test]
    fn merging_waits_for_ci_unless_told_not_to() {
        use forge::ChecksStatus::*;
        for status in [None, Passed] {
            assert!(may_merge(status, false).is_ok());
        }
        for status in [Pending, Failed] {
            assert!(matches!(
                may_merge(status, false),
                Err(AppError::ChecksNotPassed { .. })
            ));
            assert!(may_merge(status, true).is_ok());
        }
    }
}
