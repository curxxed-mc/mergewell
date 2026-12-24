//! Read-only browsing of Forgejo and Gitea repositories (Codeberg,
//! gitea.com, self-hosted) over the v1 REST API.

use serde::Deserialize;

use crate::browse::{
    AccountRepo, Check, Checks, CommitSummary, EntryKind, FileContent, MergeMethod, NewPullRequest,
    PullRequest, RepoInfo, Tree, TreeEntry, status_state, strip_draft_prefix,
};
use crate::github::{MAX_FILE_BYTES, encode_path};
use crate::http::{Http, encode_component};
use crate::review::{Anchor, Conversation, Entry, LineRef, Note, ReviewState, Verdict};
use crate::{ForgeError, ForgeKind, accounts};
use mergewell_model::{CommitDetail, FileDiff, coauthors, diff, plain_line};

const MAX_TREE_PAGES: u32 = 20; // 1,000 entries per page
/// Diffs bigger than this are cut off.
const MAX_DIFF_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Clone)]
pub struct ForgejoBrowser {
    http: Http,
    api: String,
}

impl ForgejoBrowser {
    pub fn new(host: &str, token: Option<String>) -> Self {
        let auth = token.map(|t| accounts::auth_header(ForgeKind::Forgejo, &t));
        Self {
            http: Http::new(host, auth),
            api: accounts::api_base(ForgeKind::Forgejo, host),
        }
    }

    fn repo_url(&self, owner: &str, name: &str) -> String {
        format!(
            "{}/repos/{}/{}",
            self.api,
            encode_component(owner),
            encode_component(name)
        )
    }

    pub fn repo(&self, owner: &str, name: &str) -> Result<RepoInfo, ForgeError> {
        #[derive(Deserialize)]
        struct Repo {
            full_name: String,
            description: Option<String>,
            default_branch: String,
            #[serde(default)]
            stars_count: u64,
            #[serde(default)]
            private: bool,
            html_url: String,
            #[serde(default)]
            empty: bool,
        }
        let r: Repo = self.http.get_json(&self.repo_url(owner, name))?;
        if r.empty {
            return Err(self.http.error("the repository is empty"));
        }
        Ok(RepoInfo {
            full_name: r.full_name,
            description: r.description.filter(|d| !d.trim().is_empty()),
            default_branch: r.default_branch,
            stars: r.stars_count,
            private: r.private,
            web_url: r.html_url,
        })
    }

    /// Repositories you own or can reach through an organization or as a
    /// collaborator (up to 1,000).
    pub fn my_repositories(&self) -> Result<Vec<AccountRepo>, ForgeError> {
        #[derive(Deserialize)]
        struct Repo {
            full_name: String,
            description: Option<String>,
            #[serde(default)]
            private: bool,
            clone_url: String,
            html_url: String,
            #[serde(default)]
            updated_at: String,
        }
        if !self.http.signed_in() {
            return Err(ForgeError::NotSignedIn(self.http.host().to_string()));
        }
        // Servers cap page sizes (Codeberg at 50), so a short page isn't
        // the end; an empty one is.
        let mut out: Vec<AccountRepo> = Vec::new();
        for page in 1..=20 {
            let batch: Vec<Repo> = self
                .http
                .get_json(&format!("{}/user/repos?limit=50&page={page}", self.api))?;
            if batch.is_empty() {
                break;
            }
            out.extend(batch.into_iter().map(|r| AccountRepo {
                full_name: r.full_name,
                description: r.description.filter(|d| !d.trim().is_empty()),
                private: r.private,
                clone_url: r.clone_url,
                web_url: r.html_url,
                updated_at: r.updated_at,
            }));
        }
        Ok(out)
    }

    /// Up to 100 branches (two pages of 50), and whether there are more.
    pub fn branches(&self, owner: &str, name: &str) -> Result<(Vec<String>, bool), ForgeError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        const LIMIT: usize = 50;
        let base = format!("{}/branches?limit={LIMIT}", self.repo_url(owner, name));
        let mut names = Vec::new();
        for page in 1..=2 {
            let batch: Vec<Branch> = self.http.get_json(&format!("{base}&page={page}"))?;
            let full = batch.len() == LIMIT;
            names.extend(batch.into_iter().map(|b| b.name));
            if !full {
                return Ok((names, false));
            }
        }
        Ok((names, true))
    }

    /// Branches whose names contain `query`, case-insensitively (up to 50).
    /// Forgejo has no branch search, so this pages through the branches.
    pub fn search_branches(
        &self,
        owner: &str,
        name: &str,
        query: &str,
    ) -> Result<Vec<String>, ForgeError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        const LIMIT: usize = 50;
        let needle = query.to_lowercase();
        let base = format!("{}/branches?limit={LIMIT}", self.repo_url(owner, name));
        let mut found = Vec::new();
        for page in 1..=10 {
            let batch: Vec<Branch> = self.http.get_json(&format!("{base}&page={page}"))?;
            let full = batch.len() == LIMIT;
            found.extend(
                batch
                    .into_iter()
                    .map(|b| b.name)
                    .filter(|b| b.to_lowercase().contains(&needle)),
            );
            if !full || found.len() >= LIMIT {
                break;
            }
        }
        found.truncate(LIMIT);
        Ok(found)
    }

    pub fn tree(&self, owner: &str, name: &str, branch: &str) -> Result<Tree, ForgeError> {
        #[derive(Deserialize)]
        struct Page {
            #[serde(default)]
            tree: Vec<Entry>,
            #[serde(default)]
            truncated: bool,
        }
        #[derive(Deserialize)]
        struct Entry {
            path: String,
            #[serde(rename = "type")]
            kind: String,
            size: Option<u64>,
        }
        let base = format!(
            "{}/git/trees/{}?recursive=true&per_page=1000",
            self.repo_url(owner, name),
            encode_component(branch)
        );
        let mut entries = Vec::new();
        let mut truncated = false;
        for page in 1..=MAX_TREE_PAGES {
            let p: Page = self.http.get_json(&format!("{base}&page={page}"))?;
            entries.extend(p.tree.into_iter().filter_map(|e| {
                let kind = match e.kind.as_str() {
                    "blob" => EntryKind::File,
                    "tree" => EntryKind::Dir,
                    "commit" => EntryKind::Submodule,
                    _ => return None,
                };
                Some(TreeEntry {
                    path: e.path,
                    size: (kind == EntryKind::File).then_some(e.size).flatten(),
                    kind,
                })
            }));
            if !p.truncated {
                break;
            }
            truncated = page == MAX_TREE_PAGES;
        }
        Ok(Tree::new(entries, truncated))
    }

    pub fn commits(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<Vec<CommitSummary>, ForgeError> {
        let url = format!(
            "{}/commits?sha={}&limit=50&stat=false&files=false&verification=false",
            self.repo_url(owner, name),
            encode_component(branch)
        );
        let commits: Vec<ApiCommit> = self.http.get_json(&url)?;
        Ok(commits
            .into_iter()
            .map(|c| CommitSummary {
                summary: c
                    .commit
                    .message
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
                author: plain_line(&c.author.map(|a| a.login).unwrap_or(c.commit.author.name)),
                email: plain_line(&c.commit.author.email),
                coauthors: coauthors(&c.commit.message),
                date: c
                    .commit
                    .author
                    .date
                    .get(..10)
                    .unwrap_or_default()
                    .to_string(),
                sha: c.sha,
            })
            .collect())
    }

    /// Message from the commit endpoint; diff from the `.diff` endpoint,
    /// which returns standard git diff text.
    pub fn commit(&self, owner: &str, name: &str, sha: &str) -> Result<CommitDetail, ForgeError> {
        #[derive(Deserialize)]
        struct Parent {
            sha: String,
        }
        #[derive(Deserialize)]
        struct Full {
            #[serde(flatten)]
            base: ApiCommit,
            #[serde(default)]
            parents: Vec<Parent>,
        }
        let base = format!(
            "{}/git/commits/{}",
            self.repo_url(owner, name),
            encode_component(sha)
        );
        let c: Full = self
            .http
            .get_json(&format!("{base}?stat=false&files=false&verification=false"))?;
        let diff_text = self
            .http
            .get_text(&format!("{base}.diff"), MAX_DIFF_BYTES)?;
        Ok(CommitDetail {
            files: diff::parse_git_diff(&diff_text),
            message: c.base.commit.message.trim_end().to_string(),
            author: plain_line(
                &c.base
                    .author
                    .map(|a| a.login)
                    .unwrap_or(c.base.commit.author.name),
            ),
            email: plain_line(&c.base.commit.author.email),
            on_head: None,
            date: c
                .base
                .commit
                .author
                .date
                .get(..10)
                .unwrap_or_default()
                .to_string(),
            parents: c.parents.into_iter().map(|p| p.sha).collect(),
            sha: c.base.sha,
            truncated: false,
        })
    }

    /// The CI checks on a commit: its commit statuses, which is where
    /// Forgejo Actions and Woodpecker report.
    pub fn checks(&self, owner: &str, name: &str, sha: &str) -> Result<Checks, ForgeError> {
        #[derive(Deserialize)]
        struct Combined {
            #[serde(default)]
            statuses: Option<Vec<Status>>,
        }
        #[derive(Deserialize)]
        struct Status {
            context: String,
            status: String,
            target_url: Option<String>,
        }
        if sha.is_empty() {
            return Ok(Checks::default());
        }
        let combined: Combined = self.http.get_json(&format!(
            "{}/commits/{}/status",
            self.repo_url(owner, name),
            encode_component(sha)
        ))?;
        let checks = combined
            .statuses
            .unwrap_or_default()
            .into_iter()
            .map(|s| Check {
                state: status_state(&s.status),
                name: s.context,
                url: s.target_url.filter(|u| !u.is_empty()),
            })
            .collect();
        Ok(Checks { checks })
    }

    /// Open pull requests, most recently updated first.
    pub fn pull_requests(&self, owner: &str, name: &str) -> Result<Vec<PullRequest>, ForgeError> {
        let prs: Vec<ApiPull> = self.http.get_json(&format!(
            "{}/pulls?state=open&sort=recentupdate&limit=50",
            self.repo_url(owner, name)
        ))?;
        Ok(prs.into_iter().map(|p| p.into_pull(owner, name)).collect())
    }

    /// The files a pull request changes, from its `.diff`.
    pub fn pull_request_files(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<Vec<FileDiff>, ForgeError> {
        let text = self.http.get_text(
            &format!("{}/pulls/{number}.diff", self.repo_url(owner, name)),
            MAX_DIFF_BYTES,
        )?;
        Ok(diff::parse_git_diff(&text))
    }

    /// Marks a draft ready by removing the "WIP:" marker from the title.
    pub fn mark_ready(&self, owner: &str, name: &str, pr: &PullRequest) -> Result<(), ForgeError> {
        self.http.send_json(
            "PATCH",
            &format!("{}/pulls/{}", self.repo_url(owner, name), pr.number),
            &serde_json::json!({ "title": strip_draft_prefix(&pr.title) }),
        )?;
        Ok(())
    }

    pub fn merge_pull_request(
        &self,
        owner: &str,
        name: &str,
        pr: &PullRequest,
        method: MergeMethod,
        delete_branch: bool,
    ) -> Result<(), ForgeError> {
        let how = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        self.http.send_json(
            "POST",
            &format!("{}/pulls/{}/merge", self.repo_url(owner, name), pr.number),
            &serde_json::json!({
                "Do": how,
                "delete_branch_after_merge": delete_branch && !pr.from_fork,
            }),
        )?;
        Ok(())
    }

    pub fn close_pull_request(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<(), ForgeError> {
        self.http.send_json(
            "PATCH",
            &format!("{}/pulls/{number}", self.repo_url(owner, name)),
            &serde_json::json!({ "state": "closed" }),
        )?;
        Ok(())
    }

    /// Comments, reviews and diff threads. Diff comments are one request
    /// per review that has any, so only the first [`MAX_REVIEWS`] are read.
    pub fn conversation(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<Conversation, ForgeError> {
        let repo = self.repo_url(owner, name);
        let comments = self
            .http
            .get_json(&format!("{repo}/issues/{number}/comments"))?;
        let mut reviews: Vec<ApiReview> = self
            .http
            .get_json(&format!("{repo}/pulls/{number}/reviews?limit=50"))?;
        let mut truncated = reviews.len() >= 50;
        let mut inline: Vec<ApiInline> = Vec::new();
        let with_comments: Vec<u64> = reviews
            .iter()
            .filter(|r| r.comments_count > 0)
            .map(|r| r.id)
            .collect();
        truncated |= with_comments.len() > MAX_REVIEWS;
        for id in with_comments.into_iter().take(MAX_REVIEWS) {
            let batch: Vec<ApiInline> = self
                .http
                .get_json(&format!("{repo}/pulls/{number}/reviews/{id}/comments"))?;
            inline.extend(batch);
        }
        reviews.retain(|r| r.state != "PENDING");
        Ok(Conversation::new(
            map_conversation(comments, reviews, inline),
            truncated,
        ))
    }

    pub fn submit_review(
        &self,
        owner: &str,
        name: &str,
        number: u64,
        sha: &str,
        verdict: Verdict,
        body: &str,
    ) -> Result<(), ForgeError> {
        let repo = self.repo_url(owner, name);
        let event = match verdict {
            Verdict::Comment => {
                self.http.send_json(
                    "POST",
                    &format!("{repo}/issues/{number}/comments"),
                    &serde_json::json!({ "body": body }),
                )?;
                return Ok(());
            }
            Verdict::Approve => "APPROVED",
            Verdict::RequestChanges => "REQUEST_CHANGES",
        };
        self.http.send_json(
            "POST",
            &format!("{repo}/pulls/{number}/reviews"),
            &serde_json::json!({ "event": event, "body": body, "commit_id": sha }),
        )?;
        Ok(())
    }

    /// A comment on a line is a review with just that; one on a line that
    /// already has some joins their thread.
    pub fn comment_on_line(
        &self,
        owner: &str,
        name: &str,
        number: u64,
        sha: &str,
        line: &LineRef,
        body: &str,
    ) -> Result<(), ForgeError> {
        let at = line.anchor();
        let number_on = |old_side| {
            if at.old_side == old_side {
                at.line.unwrap_or(0)
            } else {
                0
            }
        };
        self.http.send_json(
            "POST",
            &format!("{}/pulls/{number}/reviews", self.repo_url(owner, name)),
            &serde_json::json!({
                "event": "COMMENT",
                "body": "",
                "commit_id": sha,
                "comments": [{
                    "path": at.path,
                    "body": body,
                    "old_position": number_on(true),
                    "new_position": number_on(false),
                }],
            }),
        )?;
        Ok(())
    }

    pub fn create_pull_request(
        &self,
        owner: &str,
        name: &str,
        new: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        // Forgejo marks drafts with a title prefix.
        let title = if new.draft && !new.title.starts_with("WIP:") {
            format!("WIP: {}", new.title)
        } else {
            new.title.clone()
        };
        let body = serde_json::json!({
            "title": title,
            "body": new.body,
            "head": new.source_branch,
            "base": new.target_branch,
        });
        let p: ApiPull = self
            .http
            .post_json(&format!("{}/pulls", self.repo_url(owner, name)), &body)?;
        Ok(p.into_pull(owner, name))
    }

    pub fn file(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        path: &str,
        size: Option<u64>,
    ) -> Result<FileContent, ForgeError> {
        if size.is_some_and(|s| s > MAX_FILE_BYTES) {
            return Ok(FileContent::TooLarge(size.unwrap_or_default()));
        }
        let url = format!(
            "{}/raw/{}?ref={}",
            self.repo_url(owner, name),
            encode_path(path),
            encode_component(branch)
        );
        self.http.get_file(&url, MAX_FILE_BYTES)
    }
}

#[derive(Deserialize)]
struct ApiPull {
    number: u64,
    title: String,
    #[serde(default)]
    body: Option<String>,
    user: Option<ApiUser>,
    #[serde(default)]
    draft: bool,
    head: ApiPullRef,
    base: ApiPullRef,
    updated_at: String,
    html_url: String,
}

#[derive(Deserialize)]
struct ApiPullRef {
    #[serde(rename = "ref")]
    branch: String,
    #[serde(default)]
    sha: String,
    repo: Option<ApiPullRepo>,
}

#[derive(Deserialize)]
struct ApiPullRepo {
    full_name: String,
}

impl ApiPull {
    fn into_pull(self, owner: &str, name: &str) -> PullRequest {
        let this_repo = format!("{owner}/{name}");
        let draft = self.draft || self.title.starts_with("WIP:") || self.title.starts_with("[WIP]");
        PullRequest {
            number: self.number,
            title: self.title,
            author: self.user.map(|u| u.login).unwrap_or_default(),
            from_fork: self
                .head
                .repo
                .as_ref()
                .is_some_and(|r| !r.full_name.eq_ignore_ascii_case(&this_repo)),
            source_branch: self.head.branch,
            target_branch: self.base.branch,
            draft,
            updated: self.updated_at.get(..10).unwrap_or_default().to_string(),
            web_url: self.html_url,
            body: self.body.unwrap_or_default(),
            api_id: String::new(),
            head_sha: self.head.sha,
        }
    }
}

/// Reviews whose diff comments are read.
const MAX_REVIEWS: usize = 30;

#[derive(Deserialize)]
struct ApiComment {
    user: Option<ApiUser>,
    created_at: String,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
struct ApiReview {
    id: u64,
    user: Option<ApiUser>,
    state: String,
    #[serde(default)]
    submitted_at: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    comments_count: u64,
}

#[derive(Deserialize)]
struct ApiInline {
    user: Option<ApiUser>,
    created_at: String,
    #[serde(default)]
    body: String,
    path: String,
    /// Line in the new file; 0 for a comment on a removed line.
    #[serde(default)]
    position: u32,
    /// Line in the old file, for a comment on a removed line.
    #[serde(default)]
    original_position: u32,
    /// Who resolved the thread, if anyone has.
    resolver: Option<ApiUser>,
}

fn note(user: Option<ApiUser>, created: String, body: String) -> Note {
    Note {
        author: user.map(|u| u.login).unwrap_or_default(),
        created,
        body,
    }
}

fn map_conversation(
    comments: Vec<ApiComment>,
    reviews: Vec<ApiReview>,
    mut inline: Vec<ApiInline>,
) -> Vec<Entry> {
    let mut entries: Vec<Entry> = comments
        .into_iter()
        .map(|c| Entry::Comment(note(c.user, c.created_at, c.body)))
        .collect();
    for r in reviews {
        let state = match r.state.as_str() {
            _ if r.dismissed => ReviewState::Dismissed,
            "APPROVED" => ReviewState::Approved,
            "REQUEST_CHANGES" => ReviewState::ChangesRequested,
            "COMMENT" => ReviewState::Commented,
            _ => continue, // asking someone for a review
        };
        if state != ReviewState::Commented || !r.body.trim().is_empty() {
            entries.push(Entry::Review {
                note: note(r.user, r.submitted_at, r.body),
                state,
            });
        }
    }
    // Forgejo has no thread ids: comments on the same line are a thread.
    inline.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let mut threads: Vec<Entry> = Vec::new();
    for c in inline {
        let old_side = c.position == 0 && c.original_position > 0;
        let line = if old_side {
            c.original_position
        } else {
            c.position
        };
        let here = Anchor {
            path: c.path,
            line: (line > 0).then_some(line),
            old_side,
        };
        let n = note(c.user, c.created_at, c.body);
        if let Some(Entry::Thread { notes, .. }) = threads
            .iter_mut()
            .find(|t| matches!(t, Entry::Thread { anchor, .. } if *anchor == here))
        {
            notes.push(n);
        } else {
            threads.push(Entry::Thread {
                id: String::new(),
                anchor: here,
                resolved: c.resolver.is_some(),
                notes: vec![n],
            });
        }
    }
    entries.extend(threads);
    entries
}

#[derive(Deserialize)]
struct ApiCommit {
    sha: String,
    commit: ApiCommitDetail,
    author: Option<ApiUser>,
}

#[derive(Deserialize)]
struct ApiCommitDetail {
    message: String,
    author: ApiGitAuthor,
}

#[derive(Deserialize)]
struct ApiGitAuthor {
    name: String,
    #[serde(default)]
    email: String,
    date: String,
}

#[derive(Deserialize)]
struct ApiUser {
    login: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::Server;

    #[test]
    fn sends_comments_and_reviews() {
        let server = Server::start(&[
            (201, "{}"),
            (200, "{}"),
            (200, "{}"),
            (422, r#"{"message":"approve your own pull is not allowed"}"#),
        ]);
        let fj = ForgejoBrowser {
            api: server.url.clone(),
            ..ForgejoBrowser::new("forgejo.test", Some("secret".into()))
        };
        for (verdict, body) in [
            (Verdict::Comment, "hi"),
            (Verdict::Approve, ""),
            (Verdict::RequestChanges, "fix"),
        ] {
            fj.submit_review("o", "r", 7, "abc", verdict, body).unwrap();
        }
        let e = fj
            .submit_review("o", "r", 7, "abc", Verdict::Approve, "")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("HTTP 422: approve your own pull is not allowed"),
            "{e}"
        );
        let sent = server.finish();
        assert_eq!(sent.len(), 4, "{sent:?}");
        assert!(sent.iter().all(|s| s.auth == "token secret"));
        assert_eq!(sent[0].what, "POST /repos/o/r/issues/7/comments");
        assert_eq!(sent[0].body, serde_json::json!({ "body": "hi" }));
        assert_eq!(sent[1].what, "POST /repos/o/r/pulls/7/reviews");
        assert_eq!(
            sent[1].body,
            serde_json::json!({ "event": "APPROVED", "body": "", "commit_id": "abc" })
        );
        assert_eq!(
            sent[2].body,
            serde_json::json!({ "event": "REQUEST_CHANGES", "body": "fix", "commit_id": "abc" })
        );
    }

    #[test]
    fn comments_on_lines() {
        let server = Server::start(&[(200, "{}"), (200, "{}")]);
        let fj = ForgejoBrowser {
            api: server.url.clone(),
            ..ForgejoBrowser::new("forgejo.test", Some("secret".into()))
        };
        for (old, new) in [(Some(4), Some(5)), (Some(4), None)] {
            let line = LineRef {
                path: "a.rs".into(),
                old_path: None,
                old,
                new,
            };
            fj.comment_on_line("o", "r", 7, "abc", &line, "hm").unwrap();
        }
        let sent = server.finish();
        assert_eq!(sent[0].what, "POST /repos/o/r/pulls/7/reviews");
        assert_eq!(
            sent[0].body,
            serde_json::json!({ "event": "COMMENT", "body": "", "commit_id": "abc", "comments": [
                { "path": "a.rs", "body": "hm", "old_position": 0, "new_position": 5 }
            ]})
        );
        assert_eq!(
            sent[1].body["comments"][0],
            serde_json::json!({ "path": "a.rs", "body": "hm", "old_position": 4, "new_position": 0 })
        );
    }

    #[test]
    fn maps_a_conversation() {
        let comments = serde_json::from_str(
            r#"[{"user":{"login":"ann"},"created_at":"2026-01-01T00:00:00Z","body":"hi"}]"#,
        )
        .unwrap();
        let reviews = serde_json::from_str(
            r#"[{"id":1,"user":{"login":"bob"},"state":"REQUEST_REVIEW","submitted_at":"2026-01-01T00:00:00Z"},
                {"id":2,"user":{"login":"bob"},"state":"APPROVED","dismissed":true,"submitted_at":"2026-01-02T00:00:00Z"},
                {"id":3,"user":{"login":"bob"},"state":"REQUEST_CHANGES","body":"fix it","submitted_at":"2026-01-03T00:00:00Z"}]"#,
        )
        .unwrap();
        let inline = serde_json::from_str(
            r#"[{"user":{"login":"bob"},"created_at":"2026-01-05T00:00:00Z","body":"second","path":"a.rs","position":0,"original_position":3},
                {"user":{"login":"bob"},"created_at":"2026-01-04T00:00:00Z","body":"first","path":"a.rs","position":0,"original_position":3,"resolver":{"login":"ann"}},
                {"user":{"login":"bob"},"created_at":"2026-01-06T00:00:00Z","body":"new side","path":"a.rs","position":3,"original_position":0}]"#,
        )
        .unwrap();
        let entries = map_conversation(comments, reviews, inline);
        assert_eq!(entries.len(), 5, "{entries:?}");
        assert!(matches!(
            &entries[1],
            Entry::Review {
                state: ReviewState::Dismissed,
                ..
            }
        ));
        let Entry::Thread {
            id: _,
            anchor,
            resolved,
            notes,
        } = &entries[3]
        else {
            panic!("{entries:?}")
        };
        assert!(*resolved && anchor.old_side && anchor.line == Some(3));
        assert_eq!(notes[0].body, "first");
        assert!(matches!(&entries[4], Entry::Thread { anchor, .. } if !anchor.old_side));
    }

    /// Browses a public Codeberg repo. `cargo test -p mergewell-forge forgejo -- --ignored`
    #[test]
    #[ignore]
    fn browses_a_public_codeberg_repo() {
        let fj = ForgejoBrowser::new("codeberg.org", None);
        let (owner, name) = ("Codeberg", "pages-server");
        let info = fj.repo(owner, name).unwrap();
        assert_eq!(info.full_name, "Codeberg/pages-server");
        let (branches, _more) = fj.branches(owner, name).unwrap();
        assert!(branches.contains(&info.default_branch));
        let tree = fj.tree(owner, name, &info.default_branch).unwrap();
        assert!(tree.get("go.mod").is_some());
        assert!(tree.get("go.mod").unwrap().size.is_some());
        let readme = tree.readme().unwrap();
        assert!(matches!(
            fj.file(owner, name, &info.default_branch, &readme.path, readme.size).unwrap(),
            FileContent::Text(t) if !t.is_empty()
        ));
        let commits = fj.commits(owner, name, &info.default_branch).unwrap();
        assert!(!commits.is_empty());
        let detail = fj.commit(owner, name, &commits[0].sha).unwrap();
        assert_eq!(detail.sha, commits[0].sha);
        assert_eq!(detail.summary(), commits[0].summary);
        assert!(!detail.files.is_empty());
        let prs = fj.pull_requests(owner, name).unwrap();
        if let Some(pr) = prs.first() {
            assert!(!pr.title.is_empty() && !pr.target_branch.is_empty());
            let files = fj.pull_request_files(owner, name, pr.number).unwrap();
            assert!(!files.is_empty());
        }
        assert!(matches!(
            fj.repo("Codeberg", "definitely-not-a-repo-xyz"),
            Err(ForgeError::NotFound { .. })
        ));
    }
}
