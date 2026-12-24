//! Read-only browsing of GitHub repositories over the REST API, without cloning.
//!
//! Opening a repo costs three API requests (repo info, recursive tree,
//! commits). File contents come from `raw.githubusercontent.com`, which
//! doesn't count against the API rate limit.

use std::time::Duration;

use serde::Deserialize;
use ureq::Agent;

use crate::ForgeError;
use crate::browse::{
    AccountRepo, Check, Checks, CommitSummary, EntryKind, FileContent, MergeMethod, NewPullRequest,
    PullRequest, RepoInfo, Tree, TreeEntry, check_run_state, status_state,
};
use crate::review::{Anchor, Conversation, Entry, LineRef, Note, ReviewState, Verdict};
use mergewell_model::{CommitDetail, DiffStatus, FileDiff, coauthors, plain_line};

const RAW: &str = "https://raw.githubusercontent.com";
const HOST: &str = "github.com";
/// Page limit for long lists.
const MAX_LIST_PAGES: u32 = 10;
/// Files larger than this aren't shown inline.
pub const MAX_FILE_BYTES: u64 = 512 * 1024;

/// A blocking GitHub client for browsing. Call it off the UI thread.
#[derive(Clone)]
pub struct GitHubBrowser {
    agent: Agent,
    token: Option<String>,
    /// The API's base URL; tests point it at a local server.
    api: String,
    /// Where files are downloaded from.
    raw: String,
}

impl GitHubBrowser {
    /// `token` raises the rate limit from 60 to 5,000 requests an hour and
    /// allows private repos.
    pub fn new(token: Option<String>) -> Self {
        let agent: Agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent(concat!("mergewell/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            agent,
            token,
            api: crate::accounts::api_base(crate::ForgeKind::GitHub, HOST),
            raw: raw_base(),
        }
    }

    /// Finds a token without a sign-in flow: `GITHUB_TOKEN`, then the
    /// GitHub CLI's login (`gh auth token`) if `gh` is installed.
    /// Stopgap until Mergewell has its own sign-in.
    pub fn from_env() -> Self {
        let token = std::env::var("GITHUB_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty())
            .or_else(gh_cli_token);
        Self::new(token)
    }

    pub fn is_signed_in(&self) -> bool {
        self.token.is_some()
    }

    pub fn repo(&self, owner: &str, name: &str) -> Result<RepoInfo, ForgeError> {
        let api = &self.api;
        let r: ApiRepo = self.get_json(&format!("{api}/repos/{owner}/{name}"))?;
        Ok(RepoInfo {
            full_name: r.full_name,
            description: r.description.filter(|d| !d.trim().is_empty()),
            default_branch: r.default_branch,
            stars: r.stargazers_count,
            private: r.private,
            web_url: r.html_url,
        })
    }

    /// Repositories the signed-in user owns, collaborates on, or can reach
    /// through an organization; most recently updated first (up to 1,000).
    pub fn my_repositories(&self) -> Result<Vec<AccountRepo>, ForgeError> {
        let api = &self.api;
        if self.token.is_none() {
            return Err(ForgeError::NotSignedIn(HOST.into()));
        }
        const PER_PAGE: usize = 100;
        let mut out = Vec::new();
        for page in 1..=10 {
            let batch: Vec<ApiRepo> = self.get_json(&format!(
                "{api}/user/repos?affiliation=owner,collaborator,organization_member\
                 &sort=updated&per_page={PER_PAGE}&page={page}"
            ))?;
            let full = batch.len() == PER_PAGE;
            out.extend(batch.into_iter().map(|r| AccountRepo {
                full_name: r.full_name,
                description: r.description.filter(|d| !d.trim().is_empty()),
                private: r.private,
                clone_url: r.clone_url,
                web_url: r.html_url,
                updated_at: r.pushed_at.or(r.updated_at).unwrap_or_default(),
            }));
            if !full {
                break;
            }
        }
        Ok(out)
    }

    /// Up to 100 branches, and whether there are more.
    pub fn branches(&self, owner: &str, name: &str) -> Result<(Vec<String>, bool), ForgeError> {
        let api = &self.api;
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        let batch: Vec<Branch> =
            self.get_json(&format!("{api}/repos/{owner}/{name}/branches?per_page=100"))?;
        let more = batch.len() == 100;
        Ok((batch.into_iter().map(|b| b.name).collect(), more))
    }

    /// Branches whose names start with `query` (up to 50).
    pub fn search_branches(
        &self,
        owner: &str,
        name: &str,
        query: &str,
    ) -> Result<Vec<String>, ForgeError> {
        let api = &self.api;
        #[derive(Deserialize)]
        struct Ref {
            #[serde(rename = "ref")]
            name: String,
        }
        let refs: Vec<Ref> = self.get_json(&format!(
            "{api}/repos/{owner}/{name}/git/matching-refs/heads/{}",
            encode_path(query)
        ))?;
        Ok(refs
            .into_iter()
            .filter_map(|r| r.name.strip_prefix("refs/heads/").map(str::to_string))
            .take(50)
            .collect())
    }

    /// The CI checks on a commit: check runs (GitHub Actions and other
    /// apps) plus commit statuses (older integrations).
    pub fn checks(&self, owner: &str, name: &str, sha: &str) -> Result<Checks, ForgeError> {
        let api = &self.api;
        #[derive(Deserialize)]
        struct Runs {
            check_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            name: String,
            status: String,
            conclusion: Option<String>,
            html_url: Option<String>,
        }
        #[derive(Deserialize)]
        struct Combined {
            statuses: Vec<Status>,
        }
        #[derive(Deserialize)]
        struct Status {
            context: String,
            state: String,
            target_url: Option<String>,
        }
        if sha.is_empty() {
            return Ok(Checks::default());
        }
        let runs: Runs = self.get_json(&format!(
            "{api}/repos/{owner}/{name}/commits/{sha}/check-runs?per_page=100"
        ))?;
        let combined: Combined =
            self.get_json(&format!("{api}/repos/{owner}/{name}/commits/{sha}/status"))?;
        let mut checks: Vec<Check> = runs
            .check_runs
            .into_iter()
            .map(|r| Check {
                state: check_run_state(&r.status, r.conclusion.as_deref()),
                name: r.name,
                url: r.html_url,
            })
            .collect();
        checks.extend(combined.statuses.into_iter().map(|s| Check {
            state: status_state(&s.state),
            name: s.context,
            url: s.target_url,
        }));
        Ok(Checks { checks })
    }

    /// Open pull requests, most recently updated first.
    pub fn pull_requests(&self, owner: &str, name: &str) -> Result<Vec<PullRequest>, ForgeError> {
        let api = &self.api;
        let prs: Vec<ApiPull> = self.get_json(&format!(
            "{api}/repos/{owner}/{name}/pulls?state=open&sort=updated&direction=desc&per_page=50"
        ))?;
        Ok(prs.into_iter().map(|p| p.into_pull(owner, name)).collect())
    }

    /// The files a pull request changes, with patches (up to 300 files).
    pub fn pull_request_files(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<Vec<FileDiff>, ForgeError> {
        let api = &self.api;
        let mut files = Vec::new();
        for page in 1..=3 {
            let batch: Vec<ApiCommitFile> = self.get_json(&format!(
                "{api}/repos/{owner}/{name}/pulls/{number}/files?per_page=100&page={page}"
            ))?;
            let done = batch.len() < 100;
            files.extend(batch);
            if done {
                break;
            }
        }
        Ok(map_files(files))
    }

    /// Every page of a list (100 at a time), and whether it was cut short.
    fn get_pages<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<(Vec<T>, bool), ForgeError> {
        let mut out = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let batch: Vec<T> = self.get_json(&format!("{url}?per_page=100&page={page}"))?;
            let full = batch.len() == 100;
            out.extend(batch);
            if !full {
                return Ok((out, false));
            }
        }
        Ok((out, true))
    }

    /// Comments, reviews and diff threads (three lists on GitHub).
    pub fn conversation(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<Conversation, ForgeError> {
        let api = &self.api;
        let repo = format!("{api}/repos/{owner}/{name}");
        let (comments, more1) = self.get_pages(&format!("{repo}/issues/{number}/comments"))?;
        let (reviews, more2) = self.get_pages(&format!("{repo}/pulls/{number}/reviews"))?;
        let (inline, more3) = self.get_pages(&format!("{repo}/pulls/{number}/comments"))?;
        Ok(Conversation::new(
            map_conversation(comments, reviews, inline),
            more1 || more2 || more3,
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
        let api = &self.api;
        let repo = format!("{api}/repos/{owner}/{name}");
        let event = match verdict {
            Verdict::Comment => {
                self.send_json(
                    "POST",
                    &format!("{repo}/issues/{number}/comments"),
                    &serde_json::json!({ "body": body }),
                )?;
                return Ok(());
            }
            Verdict::Approve => "APPROVE",
            Verdict::RequestChanges => "REQUEST_CHANGES",
        };
        self.send_json(
            "POST",
            &format!("{repo}/pulls/{number}/reviews"),
            &serde_json::json!({ "event": event, "body": body, "commit_id": sha }),
        )?;
        Ok(())
    }

    pub fn reply(
        &self,
        owner: &str,
        name: &str,
        number: u64,
        thread: &str,
        body: &str,
    ) -> Result<(), ForgeError> {
        let api = &self.api;
        self.send_json(
            "POST",
            &format!("{api}/repos/{owner}/{name}/pulls/{number}/comments/{thread}/replies"),
            &serde_json::json!({ "body": body }),
        )?;
        Ok(())
    }

    pub fn comment_on_line(
        &self,
        owner: &str,
        name: &str,
        number: u64,
        sha: &str,
        line: &LineRef,
        body: &str,
    ) -> Result<(), ForgeError> {
        let api = &self.api;
        let at = line.anchor();
        self.send_json(
            "POST",
            &format!("{api}/repos/{owner}/{name}/pulls/{number}/comments"),
            &serde_json::json!({
                "body": body,
                "commit_id": sha,
                "path": at.path,
                "line": at.line,
                "side": if at.old_side { "LEFT" } else { "RIGHT" },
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
        let api = &self.api;
        let body = serde_json::json!({
            "title": new.title,
            "body": new.body,
            "head": new.source_branch,
            "base": new.target_branch,
            "draft": new.draft,
        });
        let p: ApiPull = self.post_json(&format!("{api}/repos/{owner}/{name}/pulls"), &body)?;
        Ok(p.into_pull(owner, name))
    }

    /// Marks a draft pull request ready for review (GraphQL-only on GitHub).
    pub fn mark_ready(&self, pr: &PullRequest) -> Result<(), ForgeError> {
        let api = &self.api;
        if pr.api_id.is_empty() {
            return Err(request_error(
                "missing pull request id; refresh and try again".into(),
            ));
        }
        let reply = self.send_json(
            "POST",
            &format!("{api}/graphql"),
            &serde_json::json!({
                "query": "mutation($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } } }",
                "variables": { "id": pr.api_id },
            }),
        )?;
        // GraphQL reports failures with HTTP 200 and an `errors` list.
        if let Some(errors) = reply["errors"].as_array().filter(|e| !e.is_empty()) {
            let msg: Vec<_> = errors
                .iter()
                .filter_map(|e| e["message"].as_str())
                .collect();
            return Err(request_error(msg.join("; ")));
        }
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
        let api = &self.api;
        let method = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        self.send_json(
            "PUT",
            &format!("{api}/repos/{owner}/{name}/pulls/{}/merge", pr.number),
            &serde_json::json!({ "merge_method": method }),
        )?;
        if delete_branch && !pr.from_fork {
            self.delete(&format!(
                "{api}/repos/{owner}/{name}/git/refs/heads/{}",
                encode_path(&pr.source_branch)
            ))?;
        }
        Ok(())
    }

    pub fn close_pull_request(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<(), ForgeError> {
        let api = &self.api;
        self.send_json(
            "PATCH",
            &format!("{api}/repos/{owner}/{name}/pulls/{number}"),
            &serde_json::json!({ "state": "closed" }),
        )?;
        Ok(())
    }

    fn delete(&self, url: &str) -> Result<(), ForgeError> {
        let mut req = self
            .agent
            .delete(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let mut resp = req.call().map_err(|e| request_error(e.to_string()))?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) || status == 404 || status == 422 {
            // 404/422: the branch is already gone.
            return Ok(());
        }
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        Err(request_error(format!(
            "HTTP {status}: {}",
            crate::http::api_message(&text)
        )))
    }

    /// The latest commits on `branch`, newest first.
    pub fn commits(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<Vec<CommitSummary>, ForgeError> {
        let api = &self.api;
        let url = format!(
            "{api}/repos/{owner}/{name}/commits?sha={}&per_page=50",
            encode_path(branch)
        );
        let commits: Vec<ApiCommit> = self.get_json(&url)?;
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

    /// One commit with its message and per-file patches (one request).
    /// GitHub lists at most 300 files and omits patches for huge files.
    pub fn commit(&self, owner: &str, name: &str, sha: &str) -> Result<CommitDetail, ForgeError> {
        let api = &self.api;
        let c: ApiCommitFull = self.get_json(&format!(
            "{api}/repos/{owner}/{name}/commits/{}",
            encode_path(sha)
        ))?;
        let files = map_files(c.files);
        Ok(CommitDetail {
            truncated: files.len() >= 300,
            files,
            message: c.commit.message.trim_end().to_string(),
            author: plain_line(&c.author.map(|a| a.login).unwrap_or(c.commit.author.name)),
            email: plain_line(&c.commit.author.email),
            on_head: None,
            date: c
                .commit
                .author
                .date
                .get(..10)
                .unwrap_or_default()
                .to_string(),
            parents: c.parents.into_iter().map(|p| p.sha).collect(),
            sha: c.sha,
        })
    }

    /// Every file and folder on `branch`, in one request.
    pub fn tree(&self, owner: &str, name: &str, branch: &str) -> Result<Tree, ForgeError> {
        let api = &self.api;
        let url = format!(
            "{api}/repos/{owner}/{name}/git/trees/{}?recursive=1",
            encode_path(branch)
        );
        let t: ApiTree = self.get_json(&url)?;
        let entries = t
            .tree
            .into_iter()
            .filter_map(|e| {
                let kind = match e.kind.as_str() {
                    "blob" => EntryKind::File,
                    "tree" => EntryKind::Dir,
                    "commit" => EntryKind::Submodule,
                    _ => return None,
                };
                Some(TreeEntry {
                    path: e.path,
                    kind,
                    size: e.size,
                })
            })
            .collect();
        Ok(Tree::new(entries, t.truncated))
    }

    /// A file's contents. `size` (from the tree) skips the download for big files.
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
            "{}/{owner}/{name}/{}/{}",
            self.raw,
            encode_path(branch),
            encode_path(path)
        );
        let mut resp = self.send(&url)?;
        let mut bytes = Vec::new();
        use std::io::Read;
        resp.body_mut()
            .as_reader()
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| request_error(e.to_string()))?;
        Ok(FileContent::from_bytes(bytes, MAX_FILE_BYTES))
    }

    fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, ForgeError> {
        self.send(url)?
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_json()
            .map_err(|e| request_error(format!("unexpected response: {e}")))
    }

    fn post_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<T, ForgeError> {
        let value = self.send_json("POST", url, body)?;
        serde_json::from_value(value)
            .map_err(|e| request_error(format!("unexpected response: {e}")))
    }

    /// Sends a JSON body with POST, PUT or PATCH; `null` for an empty reply.
    fn send_json(
        &self,
        method: &str,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ForgeError> {
        let mut req = match method {
            "PUT" => self.agent.put(url),
            "PATCH" => self.agent.patch(url),
            _ => self.agent.post(url),
        }
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let mut resp = req
            .send_json(body)
            .map_err(|e| request_error(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(request_error(format!(
                "HTTP {status}: {}",
                crate::http::api_message(&text)
            )));
        }
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| request_error(format!("unexpected response: {e}")))
    }

    fn send(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>, ForgeError> {
        let mut req = self
            .agent
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let resp = req.call().map_err(|e| request_error(e.to_string()))?;

        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(resp);
        }
        let rate_limited = resp
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v == "0");
        Err(match status {
            403 | 429 if rate_limited => ForgeError::RateLimited {
                host: HOST.into(),
                signed_in: self.token.is_some(),
            },
            404 => ForgeError::NotFound {
                host: HOST.into(),
                signed_in: self.token.is_some(),
            },
            409 => request_error("the repository is empty".into()),
            other => request_error(format!("HTTP {other}")),
        })
    }
}

fn raw_base() -> String {
    #[cfg(feature = "test-api")]
    if let Some(base) = crate::accounts::test_api() {
        return format!("{base}/raw");
    }
    RAW.into()
}

/// The GitHub CLI's token for github.com, if `gh` is installed and signed in.
pub fn gh_cli_token() -> Option<String> {
    let out = std::process::Command::new("gh")
        .args(["auth", "token", "--hostname", HOST])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let token = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !token.is_empty()).then_some(token)
}

/// GitHub's per-file change list (commits and pull requests) as diffs.
fn map_files(files: Vec<ApiCommitFile>) -> Vec<FileDiff> {
    files
        .into_iter()
        .map(|f| {
            let status = match f.status.as_str() {
                "added" => DiffStatus::Added,
                "removed" => DiffStatus::Deleted,
                "renamed" => DiffStatus::Renamed,
                "copied" => DiffStatus::Copied,
                _ => DiffStatus::Modified,
            };
            // No patch but lines changed means GitHub left it out (too big);
            // no patch and nothing changed is binary or a pure rename.
            let binary = f.patch.is_none() && f.changes == 0 && status != DiffStatus::Renamed;
            let too_large = f.patch.is_none() && f.changes > 0;
            FileDiff {
                path: f.filename,
                old_path: f.previous_filename,
                status,
                additions: f.additions,
                deletions: f.deletions,
                binary,
                patch: f
                    .patch
                    .map(|p| if p.ends_with('\n') { p } else { p + "\n" }),
                too_large,
            }
        })
        .collect()
}

fn note(user: Option<ApiUser>, created: Option<String>, body: Option<String>) -> Note {
    Note {
        // GitHub shows deleted accounts as "ghost".
        author: user.map_or_else(|| "ghost".into(), |u| u.login),
        created: created.unwrap_or_default(),
        body: body.unwrap_or_default(),
    }
}

fn map_conversation(
    comments: Vec<ApiComment>,
    reviews: Vec<ApiReview>,
    inline: Vec<ApiInline>,
) -> Vec<Entry> {
    let mut entries: Vec<Entry> = comments
        .into_iter()
        .map(|c| Entry::Comment(note(c.user, c.created_at, c.body)))
        .collect();
    for r in reviews {
        let state = match r.state.as_str() {
            "APPROVED" => ReviewState::Approved,
            "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
            "DISMISSED" => ReviewState::Dismissed,
            "COMMENTED" => ReviewState::Commented,
            _ => continue, // PENDING: your own, not submitted yet
        };
        let note = note(r.user, r.submitted_at, r.body);
        // An empty "commented" review only carries diff comments.
        if state != ReviewState::Commented || !note.body.trim().is_empty() {
            entries.push(Entry::Review { note, state });
        }
    }
    // Replies name the thread's first comment; they come after it.
    let mut threads: Vec<(u64, Entry)> = Vec::new();
    for c in inline {
        let n = note(c.user, c.created_at, c.body);
        let root = c.in_reply_to_id.unwrap_or(c.id);
        if let Some((_, Entry::Thread { notes, .. })) =
            threads.iter_mut().find(|(id, _)| *id == root)
        {
            notes.push(n);
            continue;
        }
        threads.push((
            root,
            Entry::Thread {
                id: root.to_string(),
                anchor: Anchor {
                    path: c.path,
                    line: c.line,
                    old_side: c.side.as_deref() == Some("LEFT"),
                },
                resolved: false, // only GitHub's GraphQL API says
                notes: vec![n],
            },
        ));
    }
    entries.extend(threads.into_iter().map(|(_, e)| e));
    entries
}

fn request_error(message: String) -> ForgeError {
    ForgeError::Request {
        host: HOST.into(),
        message,
    }
}

/// Percent-encodes each `/`-separated segment of a path for use in a URL.
pub(crate) fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[derive(Deserialize)]
struct ApiRepo {
    full_name: String,
    description: Option<String>,
    default_branch: String,
    stargazers_count: u64,
    private: bool,
    html_url: String,
    #[serde(default)]
    clone_url: String,
    #[serde(default)]
    pushed_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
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

#[derive(Deserialize)]
struct ApiComment {
    user: Option<ApiUser>,
    created_at: Option<String>,
    body: Option<String>,
}

#[derive(Deserialize)]
struct ApiReview {
    user: Option<ApiUser>,
    state: String,
    submitted_at: Option<String>,
    body: Option<String>,
}

#[derive(Deserialize)]
struct ApiInline {
    id: u64,
    in_reply_to_id: Option<u64>,
    user: Option<ApiUser>,
    created_at: Option<String>,
    body: Option<String>,
    path: String,
    line: Option<u32>,
    side: Option<String>,
}

#[derive(Deserialize)]
struct ApiCommitFull {
    sha: String,
    commit: ApiCommitDetail,
    author: Option<ApiUser>,
    #[serde(default)]
    parents: Vec<ApiParent>,
    #[serde(default)]
    files: Vec<ApiCommitFile>,
}

#[derive(Deserialize)]
struct ApiParent {
    sha: String,
}

#[derive(Deserialize)]
struct ApiPull {
    number: u64,
    #[serde(default)]
    node_id: String,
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
        PullRequest {
            number: self.number,
            title: self.title,
            author: self.user.map(|u| u.login).unwrap_or_default(),
            from_fork: self
                .head
                .repo
                .as_ref()
                .is_none_or(|r| !r.full_name.eq_ignore_ascii_case(&this_repo)),
            source_branch: self.head.branch,
            target_branch: self.base.branch,
            draft: self.draft,
            updated: self.updated_at.get(..10).unwrap_or_default().to_string(),
            web_url: self.html_url,
            body: self.body.unwrap_or_default(),
            api_id: self.node_id,
            head_sha: self.head.sha,
        }
    }
}

#[derive(Deserialize)]
struct ApiCommitFile {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: usize,
    deletions: usize,
    changes: usize,
    patch: Option<String>,
}

#[derive(Deserialize)]
struct ApiTree {
    tree: Vec<ApiTreeEntry>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ApiTreeEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::Server;

    #[test]
    fn encodes_paths() {
        assert_eq!(encode_path("src/main.rs"), "src/main.rs");
        assert_eq!(encode_path("docs/my file#1.md"), "docs/my%20file%231.md");
        assert_eq!(encode_path("feature/ü"), "feature/%C3%BC");
    }

    #[test]
    fn maps_a_conversation() {
        let comments = serde_json::from_str(
            r#"[{"user":{"login":"ann"},"created_at":"2026-01-02T00:00:00Z","body":"hi"}]"#,
        )
        .unwrap();
        let reviews = serde_json::from_str(
            r#"[{"user":{"login":"bob"},"state":"COMMENTED","submitted_at":"2026-01-01T00:00:00Z","body":""},
                {"user":{"login":"bob"},"state":"PENDING","body":"draft"},
                {"user":null,"state":"APPROVED","submitted_at":"2026-01-04T00:00:00Z","body":""}]"#,
        )
        .unwrap();
        let inline = serde_json::from_str(
            r#"[{"id":1,"user":{"login":"bob"},"created_at":"2026-01-01T00:00:00Z","body":"why?","path":"a.rs","line":4,"side":"LEFT"},
                {"id":2,"in_reply_to_id":1,"user":{"login":"ann"},"created_at":"2026-01-03T00:00:00Z","body":"because","path":"a.rs","line":4,"side":"LEFT"},
                {"id":3,"user":{"login":"bob"},"created_at":"2026-01-05T00:00:00Z","body":"old","path":"b.rs","line":null,"side":"RIGHT"}]"#,
        )
        .unwrap();
        let c = Conversation::new(map_conversation(comments, reviews, inline), false);
        // The empty and the pending review are left out; oldest first.
        assert_eq!(c.entries.len(), 4, "{c:?}");
        let Entry::Thread { anchor, notes, .. } = &c.entries[0] else {
            panic!("{c:?}")
        };
        assert!(anchor.old_side && anchor.line == Some(4));
        assert_eq!(notes.len(), 2);
        assert!(matches!(&c.entries[1], Entry::Comment(n) if n.body == "hi"));
        assert!(matches!(
            &c.entries[2],
            Entry::Review { note, state: ReviewState::Approved } if note.author == "ghost"
        ));
        assert_eq!(c.threads("b.rs").count(), 1);
    }

    fn local(url: &str) -> GitHubBrowser {
        GitHubBrowser {
            api: url.into(),
            raw: url.into(),
            ..GitHubBrowser::new(Some("secret".into()))
        }
    }

    #[test]
    fn sends_comments_and_reviews() {
        let server = Server::start(&[(201, "{}"), (200, "{}"), (200, "{}")]);
        let gh = local(&server.url);
        for (verdict, body) in [
            (Verdict::Comment, "hi"),
            (Verdict::Approve, ""),
            (Verdict::RequestChanges, "fix"),
        ] {
            gh.submit_review("o", "r", 7, "abc", verdict, body).unwrap();
        }
        let sent = server.finish();
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert!(sent.iter().all(|s| s.auth == "Bearer secret"));
        assert_eq!(sent[0].what, "POST /repos/o/r/issues/7/comments");
        assert_eq!(sent[0].body, serde_json::json!({ "body": "hi" }));
        assert_eq!(sent[1].what, "POST /repos/o/r/pulls/7/reviews");
        assert_eq!(
            sent[1].body,
            serde_json::json!({ "event": "APPROVE", "body": "", "commit_id": "abc" })
        );
        assert_eq!(sent[2].what, "POST /repos/o/r/pulls/7/reviews");
        assert_eq!(
            sent[2].body,
            serde_json::json!({ "event": "REQUEST_CHANGES", "body": "fix", "commit_id": "abc" })
        );
    }

    #[test]
    fn replies_and_comments_on_lines() {
        let server = Server::start(&[(201, "{}"), (201, "{}"), (201, "{}")]);
        let gh = local(&server.url);
        gh.reply("o", "r", 7, "99", "yes").unwrap();
        for (old, new) in [(Some(4), Some(5)), (Some(4), None)] {
            let line = LineRef {
                path: "a.rs".into(),
                old_path: None,
                old,
                new,
            };
            gh.comment_on_line("o", "r", 7, "abc", &line, "hm").unwrap();
        }
        let sent = server.finish();
        assert_eq!(sent[0].what, "POST /repos/o/r/pulls/7/comments/99/replies");
        assert_eq!(sent[0].body, serde_json::json!({ "body": "yes" }));
        assert_eq!(sent[1].what, "POST /repos/o/r/pulls/7/comments");
        assert_eq!(
            sent[1].body,
            serde_json::json!({ "body": "hm", "commit_id": "abc", "path": "a.rs", "line": 5, "side": "RIGHT" })
        );
        assert_eq!(
            sent[2].body,
            serde_json::json!({ "body": "hm", "commit_id": "abc", "path": "a.rs", "line": 4, "side": "LEFT" })
        );
    }

    #[test]
    fn a_refused_review_says_why() {
        // GitHub sends these errors as plain strings.
        let server = Server::start(&[(
            422,
            r#"{"message":"Unprocessable Entity","errors":["Can not approve your own pull request"]}"#,
        )]);
        let e = local(&server.url)
            .submit_review("o", "r", 7, "abc", Verdict::Approve, "")
            .unwrap_err()
            .to_string();
        assert_eq!(server.finish().len(), 1);
        assert!(e.contains("HTTP 422"), "{e}");
        assert!(e.contains("Can not approve your own pull request"), "{e}");
    }

    /// Hits the real API (3–4 requests). `cargo test -p mergewell-forge -- --ignored`
    #[test]
    #[ignore]
    fn browses_switchboard() {
        let gh = GitHubBrowser::from_env();
        let info = gh.repo("curxxed-mc", "switchboard").unwrap();
        assert_eq!(info.full_name, "curxxed-mc/switchboard");
        let tree = gh
            .tree("curxxed-mc", "switchboard", &info.default_branch)
            .unwrap();
        assert!(!tree.children("").is_empty());
        let commits = gh
            .commits("curxxed-mc", "switchboard", &info.default_branch)
            .unwrap();
        assert!(!commits.is_empty());
        let detail = gh
            .commit("curxxed-mc", "switchboard", &commits[0].sha)
            .unwrap();
        assert_eq!(detail.sha, commits[0].sha);
        assert_eq!(detail.summary(), commits[0].summary);
        assert!(!detail.files.is_empty());
        assert!(detail.files.iter().any(|f| !f.lines().is_empty()));
        let found = gh.search_branches("rust-lang", "rust", "beta").unwrap();
        assert!(found.iter().any(|b| b == "beta"), "{found:?}");
        let prs = gh.pull_requests("rust-lang", "rust").unwrap();
        assert!(!prs.is_empty());
        let files = gh
            .pull_request_files("rust-lang", "rust", prs[0].number)
            .unwrap();
        assert!(!files.is_empty());
        let readme = tree.readme().expect("switchboard has a README");
        let content = gh
            .file(
                "curxxed-mc",
                "switchboard",
                &info.default_branch,
                &readme.path,
                readme.size,
            )
            .unwrap();
        assert!(matches!(content, FileContent::Text(t) if !t.is_empty()));
        assert!(matches!(
            gh.repo("curxxed-mc", "definitely-not-a-repo-xyz"),
            Err(ForgeError::NotFound { .. })
        ));
    }
}
