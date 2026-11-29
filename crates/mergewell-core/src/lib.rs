//! Local Git operations for Mergewell.
//!
//! Reads (repository discovery, HEAD, remotes) go through `gix`. Anything that
//! touches the working tree or the network shells out to the user's `git`, so
//! their config, credential helpers, SSH keys, hooks and signing all just work.

pub mod branches;
pub mod credentials;
pub mod diff;
mod status;

use std::path::{Path, PathBuf};
use std::process::Command;

pub use branches::{BranchInfo, Branches, StashEntry, SwitchMode};
pub use credentials::{HttpsCredential, set_https_credentials};
pub use diff::{
    CommitDetail, DiffLine, DiffStatus, Direction, FileDiff, FilePatch, Hunk, HunkLine, LineKind,
    Selection, build_patch, parse_file_patch,
};
pub use status::{ChangeKind, FileChange, parse_porcelain_v1};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not open a Git repository at {path}: {message}")]
    Open { path: PathBuf, message: String },
    #[error("{0} is a bare repository; Mergewell needs a working tree")]
    Bare(PathBuf),
    #[error("`git {command}` failed: {stderr}")]
    GitCommand { command: String, stderr: String },
    #[error("could not run `git` (is it installed?): {0}")]
    Spawn(#[from] std::io::Error),
}

/// A remote and its fetch URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

/// An open, non-bare Git repository.
pub struct Repository {
    inner: gix::Repository,
    workdir: PathBuf,
}

impl Repository {
    /// Finds the repository containing `path`, walking up parent directories.
    pub fn discover(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let inner = gix::discover(path).map_err(|e| Error::Open {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        let workdir = inner
            .workdir()
            .ok_or_else(|| Error::Bare(path.to_path_buf()))?
            .to_path_buf();
        Ok(Self { inner, workdir })
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// The short name of the checked-out branch, or `None` on a detached HEAD.
    pub fn current_branch(&self) -> Option<String> {
        self.inner
            .head_name()
            .ok()
            .flatten()
            .map(|name| name.shorten().to_string())
    }

    /// All configured remotes that have a fetch URL.
    pub fn remotes(&self) -> Vec<Remote> {
        self.inner
            .remote_names()
            .into_iter()
            .filter_map(|name| {
                let name: &gix::bstr::BStr = name.as_ref();
                let remote = self.inner.find_remote(name).ok()?;
                let url = remote.url(gix::remote::Direction::Fetch)?;
                Some(Remote {
                    name: name.to_string(),
                    url: url.to_bstring().to_string(),
                })
            })
            .collect()
    }

    /// The remote used for forge integration: `origin` if present, else the first one.
    pub fn primary_remote(&self) -> Option<Remote> {
        let remotes = self.remotes();
        remotes
            .iter()
            .find(|r| r.name == "origin")
            .cloned()
            .or_else(|| remotes.into_iter().next())
    }

    /// Changed, staged and untracked files in the working tree.
    pub fn status(&self) -> Result<Vec<FileChange>> {
        let out = self.git(&["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
        Ok(parse_porcelain_v1(&out))
    }

    /// The tracked upstream branch and how far HEAD is ahead of / behind it.
    /// `None` when the branch has no upstream (or HEAD is detached).
    pub fn upstream_status(&self) -> Option<UpstreamStatus> {
        let upstream = self
            .git(&[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ])
            .ok()?
            .trim()
            .to_string();
        let counts = self
            .git(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
            .ok()?;
        let mut parts = counts.split_whitespace().map(str::parse::<usize>);
        let (Some(Ok(ahead)), Some(Ok(behind))) = (parts.next(), parts.next()) else {
            return None;
        };
        Some(UpstreamStatus {
            upstream,
            ahead,
            behind,
        })
    }

    /// Downloads new commits and branches from all remotes without changing
    /// the working tree.
    pub fn fetch(&self) -> Result<()> {
        self.git(&["fetch", "--all", "--prune", "--quiet"])?;
        Ok(())
    }

    /// Fetches and fast-forwards the current branch to its upstream.
    ///
    /// Only fast-forwards: if local and remote have diverged, this fails
    /// rather than creating a merge commit behind the user's back.
    pub fn pull(&self) -> Result<PullOutcome> {
        let before = self.head_id()?;
        self.git(&["pull", "--ff-only", "--quiet"])?;
        let after = self.head_id()?;
        if before == after {
            return Ok(PullOutcome::UpToDate);
        }
        let count = self
            .git(&["rev-list", "--count", &format!("{before}..{after}")])?
            .trim()
            .parse()
            .unwrap_or(0);
        Ok(PullOutcome::FastForwarded { commits: count })
    }

    /// Files on disk that Git knows about or would pick up: tracked files
    /// plus untracked ones that aren't ignored. Paths are `/`-separated,
    /// relative to the working tree.
    pub fn list_files(&self) -> Result<Vec<String>> {
        let out = self.git(&[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])?;
        let mut files: Vec<String> = out
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
        files.sort();
        files.dedup(); // a file can appear twice during a merge
        Ok(files)
    }

    /// The latest `limit` commits on HEAD, newest first. Empty for a repo
    /// with no commits yet.
    pub fn log(&self, limit: usize) -> Result<Vec<CommitInfo>> {
        if self.head_id().is_err() {
            return Ok(Vec::new());
        }
        let out = self.git(&[
            "log",
            &format!("-n{limit}"),
            "--date=short",
            "--format=%H%x1f%s%x1f%an%x1f%ad%x1e",
        ])?;
        Ok(out
            .split('\x1e')
            .filter_map(|record| {
                let mut f = record.trim_start_matches('\n').split('\x1f');
                Some(CommitInfo {
                    sha: f.next().filter(|s| !s.is_empty())?.to_string(),
                    summary: f.next()?.to_string(),
                    author: f.next()?.to_string(),
                    date: f.next()?.trim().to_string(),
                })
            })
            .collect())
    }

    /// A commit's message, author and per-file diffs. Merge commits are
    /// diffed against their first parent, like GitHub does.
    pub fn commit_detail(&self, rev: &str) -> Result<CommitDetail> {
        let header = self.git(&[
            "show",
            "-s",
            "--date=short",
            "--format=%H%x00%P%x00%an%x00%ad%x00%B",
            rev,
            "--",
        ])?;
        let mut f = header.splitn(5, '\0');
        let sha = f.next().unwrap_or_default().trim().to_string();
        let parents = f
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let author = f.next().unwrap_or_default().to_string();
        let date = f.next().unwrap_or_default().to_string();
        let message = f.next().unwrap_or_default().trim_end().to_string();

        let diff = self.git(&[
            "-c",
            "core.quotePath=false",
            "show",
            "--format=",
            "--patch",
            "--find-renames",
            "--no-color",
            "--no-ext-diff",
            "--diff-merges=first-parent",
            &sha,
            "--",
        ])?;
        Ok(CommitDetail {
            files: diff::parse_git_diff(&diff),
            sha,
            message,
            author,
            date,
            parents,
            truncated: false,
        })
    }

    /// Whether the repository has at least one commit.
    pub fn has_commits(&self) -> bool {
        self.head_id().is_ok()
    }

    /// The diff of an uncommitted change against the last commit, covering
    /// both staged and unstaged edits. New (untracked) files show as fully
    /// added. `None` if the file has no changes.
    pub fn working_diff(&self, change: &FileChange) -> Result<Option<FileDiff>> {
        if change.unstaged == Some(ChangeKind::Untracked) {
            return Ok(Some(self.untracked_diff(&change.path)));
        }
        let mut paths = vec![change.path.as_str()];
        if let Some(orig) = &change.original_path {
            paths.push(orig);
        }
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
        ];
        if self.has_commits() {
            args.push("HEAD");
        } else {
            args.push("--cached"); // nothing to compare against but the index
        }
        args.push("--");
        args.extend(paths);
        let out = self.git(&args)?;
        Ok(diff::parse_git_diff(&out)
            .into_iter()
            .find(|f| f.path == change.path)
            .or_else(|| diff::parse_git_diff(&out).into_iter().next()))
    }

    fn untracked_diff(&self, path: &str) -> FileDiff {
        let bytes = std::fs::read(self.workdir.join(path)).unwrap_or_default();
        let binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
        let (patch, additions) = if binary || bytes.is_empty() {
            (None, 0)
        } else {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            let mut patch = format!("@@ -0,0 +1,{} @@\n", lines.len());
            for line in &lines {
                patch.push('+');
                patch.push_str(line);
                patch.push('\n');
            }
            (Some(patch), lines.len())
        };
        FileDiff {
            path: path.to_string(),
            old_path: None,
            status: DiffStatus::Added,
            additions,
            deletions: 0,
            binary,
            patch,
            too_large: false,
        }
    }

    /// Stages changes (including deletions and both sides of a rename).
    pub fn stage(&self, changes: &[&FileChange]) -> Result<()> {
        let paths = change_paths(changes);
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add", "-A", "--"];
        args.extend(paths.iter().map(String::as_str));
        self.git(&args)?;
        Ok(())
    }

    /// Takes changes back out of the next commit, keeping the edits on disk.
    pub fn unstage(&self, changes: &[&FileChange]) -> Result<()> {
        let paths = change_paths(changes);
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = if self.has_commits() {
            vec!["restore", "--staged", "--"]
        } else {
            vec!["rm", "--cached", "-r", "-q", "--"]
        };
        args.extend(paths.iter().map(String::as_str));
        self.git(&args)?;
        Ok(())
    }

    pub fn stage_all(&self) -> Result<()> {
        self.git(&["add", "-A"])?;
        Ok(())
    }

    pub fn unstage_all(&self) -> Result<()> {
        if self.has_commits() {
            self.git(&["reset", "-q"])?;
        } else {
            self.git(&["rm", "--cached", "-r", "-q", "."])?;
        }
        Ok(())
    }

    /// Commits what's staged, as the user's configured Git identity.
    /// Returns the new commit's id. Hooks and signing run as usual.
    pub fn commit(&self, summary: &str, description: &str) -> Result<String> {
        let summary = summary.trim();
        let description = description.trim();
        let mut args = vec!["commit", "--quiet", "-m", summary];
        if !description.is_empty() {
            args.extend(["-m", description]);
        }
        self.git(&args)?;
        self.head_id()
    }

    /// Replaces the last commit with one that has this message and also
    /// includes whatever is staged now. Only for commits not pushed yet
    /// (see [`Repository::head_is_pushed`]).
    pub fn amend(&self, summary: &str, description: &str) -> Result<String> {
        let summary = summary.trim();
        let description = description.trim();
        let mut args = vec!["commit", "--quiet", "--amend", "-m", summary];
        if !description.is_empty() {
            args.extend(["-m", description]);
        }
        self.git(&args)?;
        self.head_id()
    }

    /// The last commit's summary and description.
    pub fn last_commit_message(&self) -> Result<(String, String)> {
        let out = self.git(&["log", "-1", "--format=%s%x00%b"])?;
        let (summary, body) = out.split_once('\0').unwrap_or((out.as_str(), ""));
        Ok((summary.trim().to_string(), body.trim().to_string()))
    }

    /// Takes back the last commit: its changes return to being staged, and
    /// its message is returned to edit and commit again. Only for commits
    /// not pushed yet, and not the very first commit.
    pub fn undo_last_commit(&self) -> Result<(String, String)> {
        if self
            .git(&["rev-parse", "--verify", "--quiet", "HEAD~1"])
            .is_err()
        {
            return Err(Error::GitCommand {
                command: "undo commit".into(),
                stderr: "the first commit of a repository can't be undone".into(),
            });
        }
        if self.head_is_pushed() {
            return Err(Error::GitCommand {
                command: "undo commit".into(),
                stderr: "the last commit is already pushed".into(),
            });
        }
        let message = self.last_commit_message()?;
        self.git(&["reset", "--soft", "--quiet", "HEAD~1"])?;
        Ok(message)
    }

    /// Whether the last commit has a parent (it isn't the first commit).
    pub fn head_has_parent(&self) -> bool {
        self.git(&["rev-parse", "--verify", "--quiet", "HEAD~1"])
            .is_ok()
    }

    /// Whether the last commit is on any remote branch we know of, i.e.
    /// someone else may have it, so it shouldn't be rewritten.
    pub fn head_is_pushed(&self) -> bool {
        self.git(&[
            "for-each-ref",
            "--count=1",
            "--contains",
            "HEAD",
            "--format=%(refname)",
            "refs/remotes",
        ])
        .is_ok_and(|out| !out.trim().is_empty())
    }

    /// Pushes the current branch. A branch with no upstream yet is pushed
    /// to the primary remote and set to track it.
    pub fn push(&self) -> Result<()> {
        if self.upstream_status().is_some() {
            self.git(&["push", "--quiet"])?;
            return Ok(());
        }
        let remote = self.primary_remote().ok_or_else(|| Error::GitCommand {
            command: "push".into(),
            stderr: "this repository has no remote to push to".into(),
        })?;
        self.git(&["push", "--quiet", "--set-upstream", &remote.name, "HEAD"])?;
        Ok(())
    }

    /// Whether any of these changed paths should refresh the view: Git's own
    /// state (HEAD, index, refs) or working-tree files Git doesn't ignore.
    /// Lets a file watcher skip churn in `target/`, `node_modules/` etc.
    pub fn is_relevant_change(&self, paths: &[PathBuf]) -> bool {
        let git_dir = self.inner.git_dir().to_path_buf();
        let mut worktree = Vec::new();
        for path in paths {
            if let Ok(rel) = path.strip_prefix(&git_dir) {
                let rel = rel.to_string_lossy();
                if rel == "HEAD"
                    || rel == "index"
                    || rel == "packed-refs"
                    || rel.starts_with("refs/")
                    || rel == "logs/refs/stash"
                {
                    return true;
                }
            } else if let Ok(rel) = path.strip_prefix(&self.workdir)
                && !rel.as_os_str().is_empty()
            {
                worktree.push(rel.to_path_buf());
            }
        }
        if worktree.is_empty() {
            return false;
        }
        match self.ignored(&worktree) {
            Ok(ignored) => worktree.iter().any(|p| !ignored.contains(p)),
            Err(_) => true, // when unsure, refresh
        }
    }

    /// Which of `paths` (relative to the working tree) Git ignores.
    fn ignored(&self, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
        use std::io::Write;
        let mut child = Command::new("git")
            .arg("-C")
            .arg(&self.workdir)
            .args(["check-ignore", "-z", "--stdin"])
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        {
            let mut stdin = child.stdin.take().expect("piped stdin");
            for p in paths {
                stdin.write_all(p.to_string_lossy().as_bytes())?;
                stdin.write_all(b"\0")?;
            }
        }
        let out = child.wait_with_output()?;
        // 0: some ignored, 1: none ignored, anything else: error.
        match out.status.code() {
            Some(0) | Some(1) => Ok(String::from_utf8_lossy(&out.stdout)
                .split('\0')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()),
            _ => Err(Error::GitCommand {
                command: "check-ignore".into(),
                stderr: "failed".into(),
            }),
        }
    }

    fn head_id(&self) -> Result<String> {
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_string())
    }

    /// Runs `git` in the working tree with a different index file, so
    /// staging there doesn't touch the real index.
    pub(crate) fn git_with_index(&self, index: &Path, args: &[&str]) -> Result<String> {
        run_git_env(
            Some(&self.workdir),
            args,
            &[("GIT_INDEX_FILE", index.as_os_str())],
        )
    }

    pub(crate) fn git_dir(&self) -> PathBuf {
        self.inner.git_dir().to_path_buf()
    }

    /// Runs `git` in the working tree and returns stdout.
    fn git(&self, args: &[&str]) -> Result<String> {
        run_git(Some(&self.workdir), args)
    }
}

fn change_paths(changes: &[&FileChange]) -> Vec<String> {
    let mut paths = Vec::new();
    for c in changes {
        paths.push(c.path.clone());
        if let Some(orig) = &c.original_path {
            paths.push(orig.clone());
        }
    }
    paths
}

/// One commit from [`Repository::log`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: String,
    pub summary: String,
    pub author: String,
    /// `YYYY-MM-DD`.
    pub date: String,
}

/// How far a branch is from its upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamStatus {
    /// e.g. `origin/main`.
    pub upstream: String,
    /// Local commits not on the upstream yet.
    pub ahead: usize,
    /// Upstream commits not pulled yet.
    pub behind: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullOutcome {
    UpToDate,
    FastForwarded { commits: usize },
}

/// Branches on a remote, read without cloning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteBranches {
    /// What the remote's HEAD points to, usually `main` or `master`.
    pub default_branch: Option<String>,
    /// Branch names, default branch first, the rest sorted.
    pub branches: Vec<String>,
}

/// Lists a remote's branches with `git ls-remote`. Works on any Git host and
/// downloads only the ref list, nothing else.
pub fn list_remote_branches(url: &str) -> Result<RemoteBranches> {
    let out = run_git(
        None,
        &["ls-remote", "--symref", "--", url, "HEAD", "refs/heads/*"],
    )?;
    Ok(parse_ls_remote(&out))
}

fn parse_ls_remote(output: &str) -> RemoteBranches {
    let mut default_branch = None;
    let mut branches = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("ref: ") {
            // "ref: refs/heads/main\tHEAD"
            if let Some((target, "HEAD")) = rest.split_once('\t') {
                default_branch = target.strip_prefix("refs/heads/").map(str::to_string);
            }
        } else if let Some((_, name)) = line.split_once('\t')
            && let Some(branch) = name.strip_prefix("refs/heads/")
        {
            branches.push(branch.to_string());
        }
    }
    branches.sort_by_key(|b| (Some(b) != default_branch.as_ref(), b.to_lowercase()));
    RemoteBranches {
        default_branch,
        branches,
    }
}

/// Clones `url` into `dest` (which must not exist or be empty) and opens it.
pub fn clone_repository(url: &str, dest: &Path) -> Result<Repository> {
    let dest_str = dest.to_string_lossy();
    run_git(None, &["clone", "--quiet", "--", url, &dest_str])?;
    Repository::discover(dest)
}

/// Turns user input into something `git clone` accepts: adds `https://` to
/// bare `host/owner/repo` input. Full URLs and scp-style SSH are kept as is.
pub fn normalize_clone_url(input: &str) -> String {
    let input = input.trim();
    let looks_like_bare_host = !input.contains("://")
        && !input.contains('@')
        && input
            .split('/')
            .next()
            .is_some_and(|host| host.contains('.'));
    if looks_like_bare_host {
        format!("https://{input}")
    } else {
        input.to_string()
    }
}

/// The folder name `git clone` would use for `url`.
pub fn repo_name_from_url(url: &str) -> Option<String> {
    let last = url.trim().trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_string())
}

/// Runs `git`, optionally in `dir`, and returns stdout.
///
/// Prompts are disabled so a missing credential fails fast with an error
/// instead of hanging on a terminal prompt nobody can see.
fn run_git(dir: Option<&Path>, args: &[&str]) -> Result<String> {
    run_git_env(dir, args, &[])
}

fn run_git_env(
    dir: Option<&Path>,
    args: &[&str],
    env: &[(&str, &std::ffi::OsStr)],
) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.envs(env.iter().copied());
    credentials::apply(&mut cmd);
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    let output = cmd
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(Error::GitCommand {
            command: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_clone_urls() {
        assert_eq!(
            normalize_clone_url("github.com/curxxed-mc/switchboard"),
            "https://github.com/curxxed-mc/switchboard"
        );
        assert_eq!(
            normalize_clone_url(" https://codeberg.org/a/b.git "),
            "https://codeberg.org/a/b.git"
        );
        assert_eq!(
            normalize_clone_url("git@github.com:a/b.git"),
            "git@github.com:a/b.git"
        );
    }

    #[test]
    fn parses_ls_remote() {
        let out = "ref: refs/heads/main\tHEAD\nabc\tHEAD\nabc\trefs/heads/main\ndef\trefs/heads/Zeta\n123\trefs/heads/feature/x\n";
        let b = parse_ls_remote(out);
        assert_eq!(b.default_branch.as_deref(), Some("main"));
        assert_eq!(b.branches, ["main", "feature/x", "Zeta"]);
        assert_eq!(parse_ls_remote(""), RemoteBranches::default());
    }

    #[test]
    fn repo_names() {
        assert_eq!(
            repo_name_from_url("https://github.com/curxxed-mc/switchboard").as_deref(),
            Some("switchboard")
        );
        assert_eq!(
            repo_name_from_url("git@gitlab.com:g/sub/app.git").as_deref(),
            Some("app")
        );
        assert_eq!(
            repo_name_from_url("https://codeberg.org/a/b.git/").as_deref(),
            Some("b")
        );
        assert_eq!(repo_name_from_url(""), None);
    }
}
