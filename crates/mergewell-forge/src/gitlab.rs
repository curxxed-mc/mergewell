//! Read-only browsing of GitLab projects (gitlab.com or self-hosted) over
//! the v4 REST API.

use serde::Deserialize;

use crate::browse::{
    AccountRepo, Check, Checks, CommitSummary, EntryKind, FileContent, MergeMethod, NewPullRequest,
    PullRequest, RepoInfo, Tree, TreeEntry, pipeline_state, strip_draft_prefix,
};
use crate::github::MAX_FILE_BYTES;
use crate::http::{Http, encode_component};
use crate::languages::{self, LanguageShare};
use crate::review::{Anchor, Conversation, Entry, LineRef, Note, ReviewState, Verdict};
use crate::{ForgeError, ForgeKind, accounts};
use mergewell_model::{CommitDetail, DiffStatus, FileDiff, coauthors, plain_line};

/// Page limits, so a huge project can't hang the app.
const MAX_TREE_PAGES: u32 = 50; // 5,000 entries
const MAX_LIST_PAGES: u32 = 10;

#[derive(Clone)]
pub struct GitLabBrowser {
    http: Http,
    api: String,
}

impl GitLabBrowser {
    pub fn new(host: &str, token: Option<String>) -> Self {
        let auth = token.map(|t| accounts::auth_header(ForgeKind::GitLab, &t));
        Self {
            http: Http::new(host, auth),
            api: accounts::api_base(ForgeKind::GitLab, host),
        }
    }

    fn project(&self, full_name: &str) -> String {
        format!("{}/projects/{}", self.api, encode_component(full_name))
    }

    pub fn repo(&self, full_name: &str) -> Result<RepoInfo, ForgeError> {
        #[derive(Deserialize)]
        struct Project {
            path_with_namespace: String,
            description: Option<String>,
            default_branch: Option<String>,
            #[serde(default)]
            star_count: u64,
            visibility: Option<String>,
            web_url: String,
        }
        let p: Project = self.http.get_json(&self.project(full_name))?;
        Ok(RepoInfo {
            full_name: p.path_with_namespace,
            description: p.description.filter(|d| !d.trim().is_empty()),
            default_branch: p
                .default_branch
                .ok_or_else(|| self.http.error("the repository is empty"))?,
            stars: p.star_count,
            private: p.visibility.as_deref() != Some("public"),
            web_url: p.web_url,
        })
    }

    /// Projects you're a member of (directly or through a group), most
    /// recently active first (up to 1,000).
    pub fn my_repositories(&self) -> Result<Vec<AccountRepo>, ForgeError> {
        #[derive(Deserialize)]
        struct Project {
            path_with_namespace: String,
            description: Option<String>,
            visibility: Option<String>,
            http_url_to_repo: String,
            web_url: String,
            #[serde(default)]
            last_activity_at: String,
        }
        if !self.http.signed_in() {
            return Err(ForgeError::NotSignedIn(self.http.host().to_string()));
        }
        let mut out = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let url = format!(
                "{}/projects?membership=true&archived=false&order_by=last_activity_at\
                 &sort=desc&per_page=100&page={page}",
                self.api
            );
            let (batch, headers): (Vec<Project>, _) = self.http.get_json_with_headers(&url)?;
            out.extend(batch.into_iter().map(|p| AccountRepo {
                full_name: p.path_with_namespace,
                description: p.description.filter(|d| !d.trim().is_empty()),
                private: p.visibility.as_deref() != Some("public"),
                clone_url: p.http_url_to_repo,
                web_url: p.web_url,
                updated_at: p.last_activity_at,
            }));
            if !has_next_page(&headers) {
                break;
            }
        }
        Ok(out)
    }

    /// The 100 most recently updated branches, and whether there are more.
    /// One request: a picker doesn't need every branch of a big project.
    pub fn branches(&self, full_name: &str) -> Result<(Vec<String>, bool), ForgeError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        let url = format!(
            "{}/repository/branches?per_page=100&sort=updated_desc",
            self.project(full_name)
        );
        let (batch, headers): (Vec<Branch>, _) = self.http.get_json_with_headers(&url)?;
        Ok((
            batch.into_iter().map(|b| b.name).collect(),
            has_next_page(&headers),
        ))
    }

    /// Branches whose names contain `query` (up to 50).
    pub fn search_branches(&self, full_name: &str, query: &str) -> Result<Vec<String>, ForgeError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        let url = format!(
            "{}/repository/branches?search={}&per_page=50",
            self.project(full_name),
            encode_component(query)
        );
        let found: Vec<Branch> = self.http.get_json(&url)?;
        Ok(found.into_iter().map(|b| b.name).collect())
    }

    /// The whole file tree. GitLab pages it 100 entries at a time; after the
    /// first page says how many there are, the rest are fetched in parallel.
    pub fn tree(&self, full_name: &str, branch: &str) -> Result<Tree, ForgeError> {
        #[derive(Deserialize)]
        struct Entry {
            path: String,
            #[serde(rename = "type")]
            kind: String,
        }
        let base = format!(
            "{}/repository/tree?ref={}&recursive=true&per_page=100",
            self.project(full_name),
            encode_component(branch)
        );
        let fetch = |page: u32| -> Result<(Vec<Entry>, ureq::http::HeaderMap), ForgeError> {
            self.http
                .get_json_with_headers(&format!("{base}&page={page}"))
        };

        let (first, headers) = fetch(1)?;
        let mut pages: Vec<Vec<Entry>> = vec![first];
        let mut truncated = false;
        let total_pages = headers
            .get("x-total-pages")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u32>().ok());

        match total_pages {
            Some(total) if total > 1 => {
                let last = total.min(MAX_TREE_PAGES);
                truncated = total > MAX_TREE_PAGES;
                let rest = fetch_pages_parallel(2..=last, |page| fetch(page).map(|(e, _)| e))?;
                pages.extend(rest);
            }
            Some(_) => {}
            // Very large projects omit the total: page through one by one.
            None => {
                let mut more = has_next_page(&headers);
                let mut page = 2;
                while more {
                    if page > MAX_TREE_PAGES {
                        truncated = true;
                        break;
                    }
                    let (batch, h) = fetch(page)?;
                    more = has_next_page(&h);
                    pages.push(batch);
                    page += 1;
                }
            }
        }

        let entries = pages
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let kind = match e.kind.as_str() {
                    "blob" => EntryKind::File,
                    "tree" => EntryKind::Dir,
                    "commit" => EntryKind::Submodule,
                    _ => return None,
                };
                // GitLab's tree has no sizes.
                Some(TreeEntry {
                    path: e.path,
                    kind,
                    size: None,
                })
            })
            .collect();
        Ok(Tree::new(entries, truncated))
    }

    pub fn commits(&self, full_name: &str, branch: &str) -> Result<Vec<CommitSummary>, ForgeError> {
        #[derive(Deserialize)]
        struct Commit {
            id: String,
            title: String,
            #[serde(default)]
            message: String,
            author_name: String,
            #[serde(default)]
            author_email: String,
            committed_date: String,
        }
        let url = format!(
            "{}/repository/commits?ref_name={}&per_page=50",
            self.project(full_name),
            encode_component(branch)
        );
        let commits: Vec<Commit> = self.http.get_json(&url)?;
        Ok(commits
            .into_iter()
            .map(|c| CommitSummary {
                sha: c.id,
                summary: c.title,
                author: plain_line(&c.author_name),
                email: plain_line(&c.author_email),
                coauthors: coauthors(&c.message),
                date: c.committed_date.get(..10).unwrap_or_default().to_string(),
            })
            .collect())
    }

    pub fn commit(&self, full_name: &str, sha: &str) -> Result<CommitDetail, ForgeError> {
        #[derive(Deserialize)]
        struct Commit {
            id: String,
            message: String,
            author_name: String,
            #[serde(default)]
            author_email: String,
            committed_date: String,
            #[serde(default)]
            parent_ids: Vec<String>,
        }
        let base = format!("{}/repository/commits/{}", self.project(full_name), sha);
        let c: Commit = self.http.get_json(&base)?;

        let mut files = Vec::new();
        let mut truncated = false;
        for page in 1..=MAX_LIST_PAGES {
            let (batch, headers): (Vec<Diff>, _) = self
                .http
                .get_json_with_headers(&format!("{base}/diff?per_page=100&page={page}"))?;
            files.extend(batch.into_iter().map(Diff::into_file_diff));
            if !has_next_page(&headers) {
                break;
            }
            truncated = page == MAX_LIST_PAGES;
        }

        Ok(CommitDetail {
            sha: c.id,
            message: c.message.trim_end().to_string(),
            author: plain_line(&c.author_name),
            email: plain_line(&c.author_email),
            on_head: None,
            date: c.committed_date.get(..10).unwrap_or_default().to_string(),
            parents: c.parent_ids,
            files,
            truncated,
        })
    }

    /// The CI checks on a merge request: its latest pipeline.
    pub fn checks(&self, full_name: &str, iid: u64) -> Result<Checks, ForgeError> {
        #[derive(Deserialize)]
        struct Pipeline {
            id: u64,
            status: String,
            web_url: Option<String>,
        }
        let pipelines: Vec<Pipeline> = self.http.get_json(&format!(
            "{}/merge_requests/{iid}/pipelines?per_page=1",
            self.project(full_name)
        ))?;
        let checks = pipelines
            .into_iter()
            .take(1)
            .map(|p| Check {
                name: format!("Pipeline #{}", p.id),
                state: pipeline_state(&p.status),
                url: p.web_url,
            })
            .collect();
        Ok(Checks { checks })
    }

    /// Open merge requests, most recently updated first.
    pub fn pull_requests(&self, full_name: &str) -> Result<Vec<PullRequest>, ForgeError> {
        let url = format!(
            "{}/merge_requests?state=opened&order_by=updated_at&sort=desc&per_page=50",
            self.project(full_name)
        );
        let mrs: Vec<ApiMergeRequest> = self.http.get_json(&url)?;
        Ok(mrs.into_iter().map(ApiMergeRequest::into_pull).collect())
    }

    /// The files a merge request changes, with hunks.
    pub fn pull_request_files(
        &self,
        full_name: &str,
        iid: u64,
    ) -> Result<Vec<FileDiff>, ForgeError> {
        let base = format!(
            "{}/merge_requests/{iid}/diffs?per_page=100",
            self.project(full_name)
        );
        let mut files = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let (batch, headers): (Vec<Diff>, _) = self
                .http
                .get_json_with_headers(&format!("{base}&page={page}"))?;
            files.extend(batch.into_iter().map(Diff::into_file_diff));
            if !has_next_page(&headers) {
                break;
            }
        }
        Ok(files)
    }

    /// Marks a draft ready by removing the "Draft:" marker from the title.
    pub fn mark_ready(&self, full_name: &str, pr: &PullRequest) -> Result<(), ForgeError> {
        self.http.send_json(
            "PUT",
            &format!("{}/merge_requests/{}", self.project(full_name), pr.number),
            &serde_json::json!({ "title": strip_draft_prefix(&pr.title) }),
        )?;
        Ok(())
    }

    /// Merges (a merge commit, or squashed). Rebase-only projects use their
    /// own setting; GitLab picks the method configured for the project.
    pub fn merge_pull_request(
        &self,
        full_name: &str,
        pr: &PullRequest,
        method: MergeMethod,
        delete_branch: bool,
    ) -> Result<(), ForgeError> {
        let result = self.http.send_json(
            "PUT",
            &format!(
                "{}/merge_requests/{}/merge",
                self.project(full_name),
                pr.number
            ),
            &serde_json::json!({
                "squash": method == MergeMethod::Squash,
                "should_remove_source_branch": delete_branch,
            }),
        );
        match result {
            Ok(_) => Ok(()),
            // GitLab's codes for "can't merge right now" carry little detail.
            Err(ForgeError::Request { message, .. }) if message.starts_with("HTTP 405") => {
                Err(self.http.error(
                    "GitLab won't merge this yet: it may be a draft, have conflicts, failing pipelines, unresolved threads or missing approvals",
                ))
            }
            Err(ForgeError::Request { message, .. }) if message.starts_with("HTTP 406") => {
                Err(self.http.error("this merge request has conflicts with the target branch"))
            }
            Err(ForgeError::Request { message, .. }) if message.starts_with("HTTP 409") => {
                Err(self.http.error("the branch changed while merging; refresh and try again"))
            }
            Err(e) => Err(e),
        }
    }

    pub fn close_pull_request(&self, full_name: &str, number: u64) -> Result<(), ForgeError> {
        self.http.send_json(
            "PUT",
            &format!("{}/merge_requests/{number}", self.project(full_name)),
            &serde_json::json!({ "state_event": "close" }),
        )?;
        Ok(())
    }

    /// Comments, approvals and diff threads: GitLab's "discussions". Needs
    /// an account, even on public projects.
    pub fn conversation(&self, full_name: &str, iid: u64) -> Result<Conversation, ForgeError> {
        if !self.http.signed_in() {
            return Err(ForgeError::NotSignedIn(self.http.host().to_string()));
        }
        let base = format!(
            "{}/merge_requests/{iid}/discussions?per_page=100",
            self.project(full_name)
        );
        let mut discussions: Vec<Discussion> = Vec::new();
        let mut truncated = false;
        for page in 1..=MAX_LIST_PAGES {
            let (batch, headers): (Vec<Discussion>, _) = self
                .http
                .get_json_with_headers(&format!("{base}&page={page}"))?;
            discussions.extend(batch);
            if !has_next_page(&headers) {
                break;
            }
            truncated = page == MAX_LIST_PAGES;
        }
        Ok(Conversation::new(map_discussions(discussions), truncated))
    }

    /// Comments on or approves a merge request. GitLab refuses an approval
    /// if the source branch has moved past `sha`.
    pub fn submit_review(
        &self,
        full_name: &str,
        iid: u64,
        sha: &str,
        verdict: Verdict,
        body: &str,
    ) -> Result<(), ForgeError> {
        let mr = format!("{}/merge_requests/{iid}", self.project(full_name));
        match verdict {
            Verdict::Comment => {}
            Verdict::Approve => {
                let result = self.http.send_json(
                    "POST",
                    &format!("{mr}/approve"),
                    &serde_json::json!({ "sha": sha }),
                );
                if let Err(ForgeError::Request { message, .. }) = &result
                    && message.starts_with("HTTP 409")
                {
                    return Err(self
                        .http
                        .error("the branch has new commits; reload and look at them first"));
                }
                result?;
            }
            Verdict::RequestChanges => {
                return Err(self
                    .http
                    .error("requesting changes isn't available through GitLab's API"));
            }
        }
        if body.is_empty() {
            return Ok(());
        }
        // The comment is a separate request: say so if only it failed.
        self.http
            .send_json(
                "POST",
                &format!("{mr}/notes"),
                &serde_json::json!({ "body": body }),
            )
            .map(|_| ())
            .map_err(|e| match verdict {
                Verdict::Approve => self
                    .http
                    .error(format!("approved, but the comment wasn't posted: {e}")),
                _ => e,
            })
    }

    pub fn reply(
        &self,
        full_name: &str,
        iid: u64,
        thread: &str,
        body: &str,
    ) -> Result<(), ForgeError> {
        self.http.send_json(
            "POST",
            &format!(
                "{}/merge_requests/{iid}/discussions/{}/notes",
                self.project(full_name),
                encode_component(thread)
            ),
            &serde_json::json!({ "body": body }),
        )?;
        Ok(())
    }

    /// GitLab places a comment by the three commits its diff is between,
    /// so those are read first; they must still be what was looked at.
    pub fn comment_on_line(
        &self,
        full_name: &str,
        iid: u64,
        sha: &str,
        line: &LineRef,
        body: &str,
    ) -> Result<(), ForgeError> {
        #[derive(Deserialize)]
        struct Mr {
            diff_refs: Option<DiffRefs>,
        }
        #[derive(Deserialize)]
        struct DiffRefs {
            // Null when the branches share no history.
            base_sha: Option<String>,
            start_sha: Option<String>,
            head_sha: Option<String>,
        }
        let mr = format!("{}/merge_requests/{iid}", self.project(full_name));
        let refs = self
            .http
            .get_json::<Mr>(&mr)?
            .diff_refs
            .filter(|r| r.start_sha.is_some() && r.head_sha.is_some())
            .ok_or_else(|| {
                self.http
                    .error("GitLab hasn't prepared this diff yet; try again")
            })?;
        if refs.head_sha.as_deref() != Some(sha) {
            return Err(self
                .http
                .error("the branch has new commits; reload and look at them first"));
        }
        let mut position = serde_json::json!({
            "position_type": "text",
            "base_sha": refs.base_sha,
            "start_sha": refs.start_sha,
            "head_sha": refs.head_sha,
            "new_path": line.path,
            "old_path": line.old_path.as_ref().unwrap_or(&line.path),
        });
        if let Some(n) = line.old {
            position["old_line"] = n.into();
        }
        if let Some(n) = line.new {
            position["new_line"] = n.into();
        }
        self.http.send_json(
            "POST",
            &format!("{mr}/discussions"),
            &serde_json::json!({ "body": body, "position": position }),
        )?;
        Ok(())
    }

    pub fn create_pull_request(
        &self,
        full_name: &str,
        new: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        // GitLab marks drafts with a title prefix.
        let title = if new.draft && !new.title.starts_with("Draft:") {
            format!("Draft: {}", new.title)
        } else {
            new.title.clone()
        };
        let body = serde_json::json!({
            "title": title,
            "description": new.body,
            "source_branch": new.source_branch,
            "target_branch": new.target_branch,
            "remove_source_branch": false,
        });
        let mr: ApiMergeRequest = self.http.post_json(
            &format!("{}/merge_requests", self.project(full_name)),
            &body,
        )?;
        Ok(mr.into_pull())
    }

    pub fn file(
        &self,
        full_name: &str,
        branch: &str,
        path: &str,
    ) -> Result<FileContent, ForgeError> {
        let url = format!(
            "{}/repository/files/{}/raw?ref={}",
            self.project(full_name),
            encode_component(path),
            encode_component(branch)
        );
        self.http.get_file(&url, MAX_FILE_BYTES)
    }

    /// GitLab's own language statistics (percentages), since its tree has
    /// no file sizes to compute them from.
    pub fn languages(&self, full_name: &str) -> Result<Vec<LanguageShare>, ForgeError> {
        let stats: std::collections::BTreeMap<String, f64> = self
            .http
            .get_json(&format!("{}/languages", self.project(full_name)))?;
        Ok(languages::from_stats(stats))
    }
}

#[derive(Deserialize)]
struct Diff {
    old_path: String,
    new_path: String,
    #[serde(default)]
    new_file: bool,
    #[serde(default)]
    renamed_file: bool,
    #[serde(default)]
    deleted_file: bool,
    #[serde(default)]
    diff: String,
    #[serde(default)]
    too_large: bool,
    #[serde(default)]
    collapsed: bool,
}

impl Diff {
    fn into_file_diff(self) -> FileDiff {
        let d = self;
        let status = if d.new_file {
            DiffStatus::Added
        } else if d.deleted_file {
            DiffStatus::Deleted
        } else if d.renamed_file {
            DiffStatus::Renamed
        } else {
            DiffStatus::Modified
        };
        let omitted = d.too_large || d.collapsed;
        let has_hunks = d.diff.starts_with("@@");
        let (additions, deletions) = count_changes(&d.diff);
        FileDiff {
            path: d.new_path,
            old_path: d.renamed_file.then_some(d.old_path),
            status,
            additions,
            deletions,
            // Binary files come back with no hunks.
            binary: !omitted && !has_hunks && status != DiffStatus::Renamed && !d.diff.is_empty(),
            patch: has_hunks.then(|| {
                if d.diff.ends_with('\n') {
                    d.diff
                } else {
                    d.diff + "\n"
                }
            }),
            too_large: omitted,
        }
    }
}

#[derive(Deserialize)]
struct Discussion {
    #[serde(default)]
    id: String,
    #[serde(default)]
    notes: Vec<ApiNote>,
}

#[derive(Deserialize)]
struct ApiNote {
    author: Option<ApiUser>,
    created_at: String,
    #[serde(default)]
    body: String,
    /// Written by GitLab itself ("approved this merge request", …).
    #[serde(default)]
    system: bool,
    #[serde(default)]
    resolved: bool,
    position: Option<Position>,
}

#[derive(Deserialize)]
struct Position {
    old_path: Option<String>,
    new_path: Option<String>,
    old_line: Option<u32>,
    new_line: Option<u32>,
}

/// Discussions as entries. Of GitLab's own notes only approvals and change
/// requests count; label changes, pushes and so on are left out.
fn map_discussions(discussions: Vec<Discussion>) -> Vec<Entry> {
    let mut entries = Vec::new();
    for d in discussions {
        let Some(first) = d.notes.first() else {
            continue;
        };
        let system = first.system;
        let resolved = first.resolved;
        let anchor = first.position.as_ref().and_then(|p| {
            Some(Anchor {
                path: p.new_path.clone().or_else(|| p.old_path.clone())?,
                line: p.new_line.or(p.old_line),
                old_side: p.new_line.is_none() && p.old_line.is_some(),
            })
        });
        let state = match first.body.as_str() {
            "approved this merge request" => Some(ReviewState::Approved),
            "requested changes" => Some(ReviewState::ChangesRequested),
            _ => None,
        };
        let mut notes: Vec<Note> = d
            .notes
            .into_iter()
            .filter(|n| system || !n.system)
            .map(|n| Note {
                author: n.author.map(|a| a.username).unwrap_or_default(),
                created: n.created_at,
                body: n.body,
            })
            .collect();
        if system {
            if let Some(state) = state {
                let mut note = notes.remove(0);
                note.body.clear();
                entries.push(Entry::Review { note, state });
            }
        } else if let Some(anchor) = anchor {
            entries.push(Entry::Thread {
                id: d.id,
                anchor,
                resolved,
                notes,
            });
        } else {
            entries.extend(notes.into_iter().map(Entry::Comment));
        }
    }
    entries
}

#[derive(Deserialize)]
struct ApiMergeRequest {
    iid: u64,
    title: String,
    #[serde(default)]
    description: Option<String>,
    author: Option<ApiUser>,
    #[serde(default)]
    draft: bool,
    source_branch: String,
    target_branch: String,
    source_project_id: Option<u64>,
    target_project_id: Option<u64>,
    updated_at: String,
    web_url: String,
    #[serde(default)]
    sha: Option<String>,
}

#[derive(Deserialize)]
struct ApiUser {
    username: String,
}

impl ApiMergeRequest {
    fn into_pull(self) -> PullRequest {
        PullRequest {
            number: self.iid,
            title: self.title,
            author: self.author.map(|a| a.username).unwrap_or_default(),
            from_fork: self.source_project_id != self.target_project_id,
            source_branch: self.source_branch,
            target_branch: self.target_branch,
            draft: self.draft,
            updated: self.updated_at.get(..10).unwrap_or_default().to_string(),
            web_url: self.web_url,
            body: self.description.unwrap_or_default(),
            api_id: String::new(),
            head_sha: self.sha.unwrap_or_default(),
        }
    }
}

/// Requests that run at once when fetching pages in parallel.
const PARALLEL_REQUESTS: usize = 8;

/// Fetches `pages` with up to [`PARALLEL_REQUESTS`] at a time, returning
/// the results in page order. The first error wins.
fn fetch_pages_parallel<T: Send>(
    pages: std::ops::RangeInclusive<u32>,
    fetch: impl Fn(u32) -> Result<T, ForgeError> + Sync,
) -> Result<Vec<T>, ForgeError> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pages: Vec<u32> = pages.collect();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<T, ForgeError>>>> =
        Mutex::new((0..pages.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..PARALLEL_REQUESTS.min(pages.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&page) = pages.get(i) else { break };
                    let result = fetch(page);
                    let failed = result.is_err();
                    results.lock().expect("results lock")[i] = Some(result);
                    if failed {
                        // Stop handing out work; others finish their page.
                        next.store(pages.len(), Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
    });
    let mut out = Vec::with_capacity(pages.len());
    for slot in results.into_inner().expect("results lock") {
        match slot {
            Some(Ok(v)) => out.push(v),
            Some(Err(e)) => return Err(e),
            None => {} // skipped after an error elsewhere
        }
    }
    Ok(out)
}

fn has_next_page(headers: &ureq::http::HeaderMap) -> bool {
    headers
        .get("x-next-page")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty())
}

/// Added and removed lines in hunk text.
fn count_changes(diff: &str) -> (usize, usize) {
    let mut add = 0;
    let mut del = 0;
    for line in diff.lines() {
        match line.as_bytes().first() {
            Some(b'+') => add += 1,
            Some(b'-') => del += 1,
            _ => {}
        }
    }
    (add, del)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Sent, Server};

    /// Submits a review to a local server giving `replies`.
    fn submit(
        replies: &[(u16, &str)],
        verdict: Verdict,
        body: &str,
    ) -> (Result<(), String>, Vec<Sent>) {
        let server = Server::start(replies);
        let gl = GitLabBrowser {
            api: server.url.clone(),
            ..GitLabBrowser::new("gitlab.test", Some("secret".into()))
        };
        let result = gl.submit_review("g/p", 7, "abc", verdict, body);
        (result.map_err(|e| e.to_string()), server.finish())
    }

    #[test]
    fn sends_comments_and_approvals() {
        let (result, sent) = submit(&[(201, "{}")], Verdict::Comment, "hi");
        result.unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].what, "POST /projects/g%2Fp/merge_requests/7/notes");
        assert_eq!(sent[0].body, serde_json::json!({ "body": "hi" }));
        assert_eq!(sent[0].auth, "Bearer secret");

        // Without text, an approval is one request; with, two.
        let (result, sent) = submit(&[(201, "{}")], Verdict::Approve, "");
        result.unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            sent[0].what,
            "POST /projects/g%2Fp/merge_requests/7/approve"
        );
        assert_eq!(sent[0].body, serde_json::json!({ "sha": "abc" }));
        let (result, sent) = submit(&[(201, "{}"), (201, "{}")], Verdict::Approve, "nice");
        result.unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].what.ends_with("/approve") && sent[1].what.ends_with("/notes"));

        // Not offered; must not send anything.
        let (result, sent) = submit(&[], Verdict::RequestChanges, "no");
        assert!(result.is_err() && sent.is_empty());
    }

    #[test]
    fn refused_approvals_say_what_happened() {
        // Moved on: nothing approved, and the comment isn't posted.
        let moved = r#"{"message":"SHA does not match HEAD of source branch"}"#;
        let (result, sent) = submit(&[(409, moved)], Verdict::Approve, "nice");
        let e = result.unwrap_err();
        assert!(e.contains("the branch has new commits"), "{e}");
        assert_eq!(sent.len(), 1);

        // Approved, but the comment failed: says which half worked.
        let (result, sent) = submit(
            &[(201, "{}"), (403, r#"{"message":"403 Forbidden"}"#)],
            Verdict::Approve,
            "nice",
        );
        let e = result.unwrap_err();
        assert!(e.contains("approved, but the comment wasn't posted"), "{e}");
        assert!(e.contains("403 Forbidden"), "{e}");
        assert_eq!(sent.len(), 2);

        let (result, _) = submit(
            &[(422, r#"{"message":"can't do that"}"#)],
            Verdict::Comment,
            "hi",
        );
        let e = result.unwrap_err();
        assert!(e.contains("can't do that"), "{e}");
    }

    #[test]
    fn parallel_pages_keep_order_and_report_errors() {
        let ok = fetch_pages_parallel(1..=20, |p| Ok::<_, ForgeError>(p * 10)).unwrap();
        assert_eq!(ok, (1..=20).map(|p| p * 10).collect::<Vec<_>>());
        let err = fetch_pages_parallel(1..=20, |p| {
            if p == 7 {
                Err(ForgeError::NotImplemented(ForgeKind::GitLab))
            } else {
                Ok(p)
            }
        });
        assert!(err.is_err());
    }

    #[test]
    fn maps_discussions() {
        let discussions = serde_json::from_str(
            r#"[
            {"notes":[{"author":{"username":"ann"},"created_at":"2026-01-01T00:00:00Z","body":"hi","system":false},
                      {"author":{"username":"bob"},"created_at":"2026-01-02T00:00:00Z","body":"hey","system":false}]},
            {"notes":[{"author":{"username":"bob"},"created_at":"2026-01-03T00:00:00Z","body":"approved this merge request","system":true}]},
            {"notes":[{"author":{"username":"bob"},"created_at":"2026-01-03T00:00:00Z","body":"added 1 commit","system":true}]},
            {"id":"d4","notes":[{"author":{"username":"bob"},"created_at":"2026-01-04T00:00:00Z","body":"why?","system":false,"resolved":true,
                       "position":{"old_path":"a.rs","new_path":"a.rs","old_line":7,"new_line":null}},
                      {"author":{"username":"bob"},"created_at":"2026-01-05T00:00:00Z","body":"changed this line","system":true}]}
            ]"#,
        )
        .unwrap();
        let entries = map_discussions(discussions);
        assert_eq!(entries.len(), 4, "{entries:?}");
        assert!(matches!(&entries[1], Entry::Comment(n) if n.author == "bob"));
        assert!(matches!(
            &entries[2],
            Entry::Review { note, state: ReviewState::Approved } if note.body.is_empty()
        ));
        let Entry::Thread {
            id,
            anchor,
            resolved,
            notes,
        } = &entries[3]
        else {
            panic!("{entries:?}")
        };
        assert_eq!(id, "d4");
        assert!(*resolved && anchor.old_side && anchor.line == Some(7));
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn replies_and_comments_on_lines() {
        let refs = r#"{"diff_refs":{"base_sha":"b","start_sha":"s","head_sha":"abc"}}"#;
        let server = Server::start(&[(201, "{}"), (200, refs), (201, "{}"), (200, refs)]);
        let gl = GitLabBrowser {
            api: server.url.clone(),
            ..GitLabBrowser::new("gitlab.test", Some("secret".into()))
        };
        gl.reply("g/p", 7, "d/1", "yes").unwrap();
        let line = LineRef {
            path: "new.rs".into(),
            old_path: Some("old.rs".into()),
            old: Some(4),
            new: Some(5),
        };
        gl.comment_on_line("g/p", 7, "abc", &line, "hm").unwrap();
        // Pushed since: says so, and sends nothing.
        let e = gl
            .comment_on_line("g/p", 7, "older", &line, "hm")
            .unwrap_err();
        assert!(e.to_string().contains("new commits"), "{e}");
        let sent = server.finish();
        assert_eq!(sent.len(), 4, "{sent:?}");
        assert_eq!(
            sent[0].what,
            "POST /projects/g%2Fp/merge_requests/7/discussions/d%2F1/notes"
        );
        assert_eq!(sent[1].what, "GET /projects/g%2Fp/merge_requests/7");
        assert_eq!(
            sent[2].what,
            "POST /projects/g%2Fp/merge_requests/7/discussions"
        );
        assert_eq!(
            sent[2].body,
            serde_json::json!({ "body": "hm", "position": {
                "position_type": "text", "base_sha": "b", "start_sha": "s", "head_sha": "abc",
                "new_path": "new.rs", "old_path": "old.rs", "old_line": 4, "new_line": 5,
            }})
        );
    }

    #[test]
    fn line_comments_without_shared_history_or_before_the_diff_is_ready() {
        let orphan = r#"{"diff_refs":{"base_sha":null,"start_sha":"s","head_sha":"abc"}}"#;
        let early = r#"{"diff_refs":{"base_sha":null,"start_sha":null,"head_sha":null}}"#;
        let server = Server::start(&[(200, orphan), (201, "{}"), (200, early)]);
        let gl = GitLabBrowser {
            api: server.url.clone(),
            ..GitLabBrowser::new("gitlab.test", Some("secret".into()))
        };
        let line = LineRef {
            path: "a.rs".into(),
            old_path: None,
            old: None,
            new: Some(1),
        };
        gl.comment_on_line("g/p", 7, "abc", &line, "hm").unwrap();
        let e = gl
            .comment_on_line("g/p", 7, "abc", &line, "hm")
            .unwrap_err();
        assert!(e.to_string().contains("hasn't prepared"), "{e}");
        let sent = server.finish();
        assert_eq!(sent.len(), 3);
        assert!(sent[1].body["position"]["base_sha"].is_null());
    }

    #[test]
    fn counts_hunk_lines() {
        assert_eq!(count_changes("@@ -1,2 +1,3 @@\n a\n-b\n+c\n+d\n"), (2, 1));
        assert_eq!(count_changes(""), (0, 0));
    }

    /// Browses a public gitlab.com project. `cargo test -p mergewell-forge gitlab -- --ignored`
    #[test]
    #[ignore]
    fn browses_a_public_gitlab_project() {
        let gl = GitLabBrowser::new("gitlab.com", None);
        let name = "gitlab-org/gitlab-shell";
        let info = gl.repo(name).unwrap();
        assert_eq!(info.full_name, name);
        assert!(!info.private);
        let (branches, _more) = gl.branches(name).unwrap();
        assert!(!branches.is_empty() && branches.len() <= 100);
        // Several pages (313 entries at the time of writing), fetched in parallel.
        let tree = gl.tree(name, &info.default_branch).unwrap();
        assert!(tree.len() > 100, "tree pagination: {} entries", tree.len());
        assert!(tree.get("go.mod").is_some());
        let readme = tree.readme().unwrap();
        assert!(matches!(
            gl.file(name, &info.default_branch, &readme.path).unwrap(),
            FileContent::Text(t) if !t.is_empty()
        ));
        let commits = gl.commits(name, &info.default_branch).unwrap();
        assert!(!commits.is_empty());
        let detail = gl.commit(name, &commits[0].sha).unwrap();
        assert_eq!(detail.sha, commits[0].sha);
        assert!(!detail.files.is_empty());
        let mrs = gl.pull_requests(name).unwrap();
        if let Some(mr) = mrs.first() {
            assert!(!mr.title.is_empty() && !mr.source_branch.is_empty());
            assert!(mr.web_url.contains("/merge_requests/"));
            assert!(matches!(
                gl.conversation(name, mr.number),
                Err(ForgeError::NotSignedIn(_))
            ));
            let files = gl.pull_request_files(name, mr.number).unwrap();
            assert!(!files.is_empty());
        }
        let found = gl.search_branches(name, "stable").unwrap();
        assert!(!found.is_empty() && found.iter().all(|b| b.contains("stable")));
        let langs = gl.languages(name).unwrap();
        assert_eq!(langs[0].name, "Go");
        assert!(matches!(
            gl.repo("gitlab-org/definitely-not-a-project-xyz"),
            Err(ForgeError::NotFound { .. })
        ));
    }

    /// The same tree fetched page by page and in parallel must match.
    #[test]
    #[ignore]
    fn parallel_tree_matches_sequential() {
        let gl = GitLabBrowser::new("gitlab.com", None);
        let name = "gitlab-org/gitlab-shell";
        let parallel = gl.tree(name, "main").unwrap();
        let mut sequential = Vec::new();
        for page in 1..=MAX_TREE_PAGES {
            #[derive(Deserialize)]
            struct Entry {
                path: String,
            }
            let url = format!(
                "{}/repository/tree?ref=main&recursive=true&per_page=100&page={page}",
                gl.project(name)
            );
            let (batch, headers): (Vec<Entry>, _) = gl.http.get_json_with_headers(&url).unwrap();
            sequential.extend(batch.into_iter().map(|e| e.path));
            if !has_next_page(&headers) {
                break;
            }
        }
        let mut got: Vec<_> = parallel.entries().iter().map(|e| e.path.clone()).collect();
        got.sort();
        sequential.sort();
        assert_eq!(got, sequential);
    }
}
