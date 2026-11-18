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
    CommitSummary, EntryKind, FileContent, NewPullRequest, PullRequest, RepoInfo, Tree, TreeEntry,
};
use mergewell_core::{CommitDetail, DiffStatus, FileDiff};

const API: &str = "https://api.github.com";
const RAW: &str = "https://raw.githubusercontent.com";
const HOST: &str = "github.com";
/// Files larger than this aren't shown inline.
pub const MAX_FILE_BYTES: u64 = 512 * 1024;

/// A blocking GitHub client for browsing. Call it off the UI thread.
#[derive(Clone)]
pub struct GitHubBrowser {
    agent: Agent,
    token: Option<String>,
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
        Self { agent, token }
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
        let r: ApiRepo = self.get_json(&format!("{API}/repos/{owner}/{name}"))?;
        Ok(RepoInfo {
            full_name: r.full_name,
            description: r.description.filter(|d| !d.trim().is_empty()),
            default_branch: r.default_branch,
            stars: r.stargazers_count,
            private: r.private,
            web_url: r.html_url,
        })
    }

    /// Up to 100 branches, and whether there are more.
    pub fn branches(&self, owner: &str, name: &str) -> Result<(Vec<String>, bool), ForgeError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        let batch: Vec<Branch> =
            self.get_json(&format!("{API}/repos/{owner}/{name}/branches?per_page=100"))?;
        let more = batch.len() == 100;
        Ok((batch.into_iter().map(|b| b.name).collect(), more))
    }

    /// Open pull requests, most recently updated first.
    pub fn pull_requests(&self, owner: &str, name: &str) -> Result<Vec<PullRequest>, ForgeError> {
        let prs: Vec<ApiPull> = self.get_json(&format!(
            "{API}/repos/{owner}/{name}/pulls?state=open&sort=updated&direction=desc&per_page=50"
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
        let mut files = Vec::new();
        for page in 1..=3 {
            let batch: Vec<ApiCommitFile> = self.get_json(&format!(
                "{API}/repos/{owner}/{name}/pulls/{number}/files?per_page=100&page={page}"
            ))?;
            let done = batch.len() < 100;
            files.extend(batch);
            if done {
                break;
            }
        }
        Ok(map_files(files))
    }

    pub fn create_pull_request(
        &self,
        owner: &str,
        name: &str,
        new: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        let body = serde_json::json!({
            "title": new.title,
            "body": new.body,
            "head": new.source_branch,
            "base": new.target_branch,
            "draft": new.draft,
        });
        let p: ApiPull = self.post_json(&format!("{API}/repos/{owner}/{name}/pulls"), &body)?;
        Ok(p.into_pull(owner, name))
    }

    /// The latest commits on `branch`, newest first.
    pub fn commits(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<Vec<CommitSummary>, ForgeError> {
        let url = format!(
            "{API}/repos/{owner}/{name}/commits?sha={}&per_page=50",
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
                author: c.author.map(|a| a.login).unwrap_or(c.commit.author.name),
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
        let c: ApiCommitFull = self.get_json(&format!(
            "{API}/repos/{owner}/{name}/commits/{}",
            encode_path(sha)
        ))?;
        let files = map_files(c.files);
        Ok(CommitDetail {
            truncated: files.len() >= 300,
            files,
            message: c.commit.message.trim_end().to_string(),
            author: c.author.map(|a| a.login).unwrap_or(c.commit.author.name),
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
        let url = format!(
            "{API}/repos/{owner}/{name}/git/trees/{}?recursive=1",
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
            "{RAW}/{owner}/{name}/{}/{}",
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
        let mut req = self
            .agent
            .post(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let mut resp = req
            .send_json(body)
            .map_err(|e| request_error(e.to_string()))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let detail = resp.body_mut().read_to_string().unwrap_or_default();
            return Err(request_error(format!(
                "HTTP {status}: {}",
                crate::http::api_message(&detail)
            )));
        }
        resp.body_mut()
            .read_json()
            .map_err(|e| request_error(format!("unexpected response: {e}")))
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
    date: String,
}

#[derive(Deserialize)]
struct ApiUser {
    login: String,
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

    #[test]
    fn encodes_paths() {
        assert_eq!(encode_path("src/main.rs"), "src/main.rs");
        assert_eq!(encode_path("docs/my file#1.md"), "docs/my%20file%231.md");
        assert_eq!(encode_path("feature/ü"), "feature/%C3%BC");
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
