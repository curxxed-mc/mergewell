//! Changes, commits and branches: everything that needs no network.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use git2::build::CheckoutBuilder;
use git2::{
    AttrCheckFlags, AttrValue, Branch, BranchType, CheckoutNotificationType, Commit, Delta, Diff,
    DiffOptions, ErrorCode, Index, Object, Oid, Patch, Repository, RepositoryState, ResetType,
    Signature, Tree,
};
use mergewell_model::{CommitDetail, DiffStatus, FileDiff, Person, date};

use crate::files::inside;
use crate::merge::{Merging, unfinished_merge};
use crate::part::{added, head_tree, on_disk, with_parts};
use crate::stash::{list, save_discarded};
use crate::{Error, Part, Result};

/// Longer diffs aren't shown.
const MAX_PATCH: usize = 512 * 1024;

/// A clone on this device.
pub struct LocalRepo {
    dir: PathBuf,
    /// Held while changing anything, so two taps can't overlap.
    writing: Mutex<()>,
}

/// Where the checked-out branch stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overview {
    /// `None` when a commit is checked out instead of a branch.
    pub branch: Option<String>,
    /// Like `origin/main`. `None` until the branch is pushed.
    pub upstream: Option<String>,
    /// Commits to push.
    pub ahead: usize,
    /// Commits to pull, as of the last time the server was asked.
    pub behind: usize,
    pub remote_url: Option<String>,
    pub stashes: usize,
    /// The last commit's message, if it isn't on the server yet. One that is
    /// can't be changed any more: others may have it.
    pub amendable: Option<Message>,
    /// It can be taken back, too. Not the first one, or a merge.
    pub undoable: bool,
    /// A merge that waits for its conflicts to be resolved, or to be
    /// finished. Until then nothing else can be committed.
    pub merging: Option<Merging>,
    /// A rebase or similar was started by another program and isn't
    /// finished. Committing or switching could spoil it.
    pub unfinished: bool,
}

/// What a commit says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub summary: String,
    pub description: String,
}

/// A file that differs from the last commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub status: DiffStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: String,
    pub summary: String,
    pub author: String,
    pub date: String,
    /// Not on the server yet.
    pub unpushed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branches {
    pub current: Option<String>,
    pub local: Vec<String>,
    /// On the server but not here, like `origin/topic`.
    pub remote: Vec<String>,
}

/// What only exists in this clone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtRisk {
    /// On any branch.
    pub commits: usize,
    pub changes: usize,
    pub stashes: usize,
}

impl LocalRepo {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let repo = Self {
            dir: dir.into(),
            writing: Mutex::new(()),
        };
        repo.git()?;
        Ok(repo)
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, ()> {
        self.writing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn git(&self) -> Result<Repository> {
        Ok(Repository::open(&self.dir)?)
    }

    pub fn overview(&self) -> Result<Overview> {
        let mut git = self.git()?;
        let stashes = list(&mut git)?.len();
        let branch = current_branch(&git)?;
        let upstream = branch.as_deref().and_then(|b| upstream(&git, b));
        let last = head_commit(&git)?;
        let ours = last.as_ref().filter(|c| !pushed(&git, c));
        let (amendable, undoable) = (
            ours.map(message),
            ours.is_some_and(|c| c.parent_count() == 1),
        );
        let head = last.as_ref().map(Commit::id);
        let (ahead, behind) = match (&upstream, head) {
            (Some((_, theirs)), Some(ours)) => git.graph_ahead_behind(ours, *theirs)?,
            (None, Some(_)) => (unpushed(&git)?.len(), 0),
            (_, None) => (0, 0),
        };
        let remote_url = match remote_name(&git, branch.as_deref()) {
            Ok(name) => git.find_remote(&name)?.url().ok().map(str::to_string),
            Err(_) => None,
        };
        Ok(Overview {
            upstream: upstream.map(|(name, _)| name),
            branch,
            ahead,
            behind,
            remote_url,
            stashes,
            amendable,
            undoable,
            merging: unfinished_merge(&git)?,
            unfinished: match git.state() {
                RepositoryState::Clean => git.index()?.has_conflicts(),
                RepositoryState::Merge => false,
                _ => true,
            },
        })
    }

    /// What deleting this clone would lose.
    pub fn at_risk(&self) -> Result<AtRisk> {
        let mut git = self.git()?;
        let stashes = list(&mut git)?.len();
        let mut walk = git.revwalk()?;
        walk.push_glob("refs/heads/*")?;
        if head_commit(&git)?.is_some() {
            walk.push_head()?;
        }
        walk.hide_glob("refs/remotes/*")?;
        Ok(AtRisk {
            commits: walk.count(),
            changes: self.changes()?.len(),
            stashes,
        })
    }

    /// Everything that differs from the last commit, by path.
    pub fn changes(&self) -> Result<Vec<Change>> {
        let git = self.git()?;
        let diff = uncommitted(&git, &mut DiffOptions::new())?;
        Ok(diff
            .deltas()
            .filter_map(|d| {
                Some(Change {
                    // A name that isn't UTF-8 can't be passed around.
                    path: d
                        .new_file()
                        .path()
                        .or(d.old_file().path())?
                        .to_str()?
                        .into(),
                    status: status(d.status()),
                })
            })
            .collect())
    }

    /// What was changed in one file.
    pub fn change_diff(&self, path: &str) -> Result<Vec<FileDiff>> {
        let git = self.git()?;
        let mut options = DiffOptions::new();
        options.pathspec(path)?.disable_pathspec_match(true);
        file_diffs(&uncommitted(&git, &mut options)?)
    }

    /// Commits these files as they are on disk, these parts of others, and
    /// nothing else. Anything another program staged stays staged.
    pub fn commit(
        &self,
        paths: &[String],
        parts: &[Part],
        summary: &str,
        description: &str,
        author: &Person,
    ) -> Result<String> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let message = written(summary, description)?;
        let who = signature(author)?;
        let parent = head_commit(&git)?;
        let mut index = git.index()?;
        let tree = self.picked(&git, &mut index, paths, parts)?;
        let before = parent.as_ref().map(Commit::tree_id);
        if before == Some(tree.id()) || (before.is_none() && tree.is_empty()) {
            return Err(Error::other("There's nothing to commit."));
        }
        let parents: Vec<_> = parent.iter().collect();
        let id = git.commit(Some("HEAD"), &who, &who, &message, &tree, &parents)?;
        index.write()?;
        Ok(id.to_string())
    }

    /// Replaces the last commit: a new message, and these changes added to
    /// it. Who wrote it and when stays.
    pub fn amend(
        &self,
        paths: &[String],
        parts: &[Part],
        summary: &str,
        description: &str,
        committer: &Person,
    ) -> Result<String> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let message = written(summary, description)?;
        let who = signature(committer)?;
        let last = not_pushed(&git)?;
        let mut index = git.index()?;
        let tree = self.picked(&git, &mut index, paths, parts)?;
        if tree.id() != last.tree_id()
            && last.parent_count() == 1
            && tree.id() == last.parent(0)?.tree_id()
        {
            return Err(Error::other(
                "That would leave nothing in the commit. Undo it instead.",
            ));
        }
        let id = last.amend(
            Some("HEAD"),
            None,
            Some(&who),
            None,
            Some(&message),
            Some(&tree),
        )?;
        index.write()?;
        Ok(id.to_string())
    }

    /// Takes back the last commit. Its changes are uncommitted again, and
    /// its message is returned to use for the next one.
    pub fn undo_commit(&self) -> Result<Message> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let last = not_pushed(&git)?;
        match last.parent_count() {
            0 => return Err(Error::other("The first commit can't be undone.")),
            1 => {}
            // Everything that was merged would look like the user's own edits.
            _ => return Err(Error::other("A merge can't be undone here.")),
        }
        git.reset(last.parent(0)?.as_object(), ResetType::Soft, None)?;
        Ok(message(&last))
    }

    /// The last commit's files with these changes made to them, which are
    /// added to the index as well.
    fn picked<'a>(
        &self,
        git: &'a Repository,
        index: &mut Index,
        paths: &[String],
        parts: &[Part],
    ) -> Result<Tree<'a>> {
        // What to commit is put together here, next to the real index.
        let mut picked = Index::new()?;
        let base = with_parts(git, head_tree(git)?.id(), parts)?;
        picked.read_tree(&git.find_tree(base)?)?;
        for part in parts {
            // What was left out shows as a change from this.
            match picked.get_path(Path::new(&part.path), 0) {
                Some(entry) => index.add(&entry)?,
                None => index.remove_path(Path::new(&part.path))?,
            }
        }
        let (there, gone): (Vec<_>, Vec<_>) = paths
            .iter()
            .partition(|p| std::fs::symlink_metadata(self.dir.join(p)).is_ok_and(|m| !m.is_dir()));
        // Deletions first: a folder can take the name of a deleted file.
        for path in gone {
            index.remove_path(Path::new(path))?;
            picked.remove_path(Path::new(path))?;
        }
        for path in there {
            let filter =
                git.get_attr(Path::new(path), "filter", AttrCheckFlags::FILE_THEN_INDEX)?;
            if matches!(AttrValue::from_string(filter), AttrValue::String("lfs")) {
                return Err(Error::other(format!(
                    "{path} is stored with Git LFS, which this app doesn't support. Leave it out."
                )));
            }
            picked.add(&added(index, path)?)?;
        }
        Ok(git.find_tree(picked.write_tree_to(git)?)?)
    }

    /// Puts a file back as it was in the last commit. A new file is deleted.
    /// What it was is kept as a stash.
    pub fn discard(&self, path: &str) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let head = head_tree(&git)?;
        let before = on_disk(self, &head, path)?;
        if before == head.id() {
            return Ok(());
        }
        save_discarded(&git, before, head.id(), path)?;
        let committed = match head_commit(&git)? {
            Some(head) => head.tree()?.get_path(Path::new(path)).is_ok(),
            None => false,
        };
        if committed {
            let mut checkout = CheckoutBuilder::new();
            checkout.force().disable_pathspec_match(true).path(path)?;
            git.checkout_head(Some(&mut checkout))?;
            return Ok(());
        }
        let full = inside(&self.dir, path)?;
        std::fs::remove_file(&full).map_err(Error::io(path))?;
        let mut index = git.index()?;
        index.remove_path(Path::new(path))?;
        Ok(index.write()?)
    }

    /// The latest commits on the checked-out branch.
    pub fn log(&self, limit: usize) -> Result<Vec<CommitInfo>> {
        let git = self.git()?;
        if head_commit(&git)?.is_none() {
            return Ok(Vec::new());
        }
        let unpushed = unpushed(&git)?;
        let mut walk = git.revwalk()?;
        walk.push_head()?;
        walk.take(limit)
            .map(|id| {
                let commit = git.find_commit(id?)?;
                let (author, _) = person(&commit.author());
                Ok(CommitInfo {
                    sha: commit.id().to_string(),
                    summary: String::from_utf8_lossy(commit.message_bytes())
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                    author,
                    date: day(&commit),
                    unpushed: unpushed.contains(&commit.id()),
                })
            })
            .collect()
    }

    pub fn commit_detail(&self, sha: &str) -> Result<CommitDetail> {
        let git = self.git()?;
        let commit = git.find_commit(Oid::from_str(sha)?)?;
        let parent = commit.parents().next().map(|p| p.tree()).transpose()?;
        let mut diff = git.diff_tree_to_tree(parent.as_ref(), Some(&commit.tree()?), None)?;
        diff.find_similar(None)?;
        let (author, email) = person(&commit.author());
        Ok(CommitDetail {
            sha: commit.id().to_string(),
            message: String::from_utf8_lossy(commit.message_bytes()).into_owned(),
            author,
            email,
            date: day(&commit),
            parents: commit.parent_ids().map(|p| p.to_string()).collect(),
            files: file_diffs(&diff)?,
            truncated: false,
            on_head: None,
        })
    }

    pub fn branches(&self) -> Result<Branches> {
        let git = self.git()?;
        let names = |kind| -> Result<Vec<String>> {
            let mut names = Vec::new();
            for branch in git.branches(Some(kind))? {
                let (branch, _) = branch?;
                // `origin/HEAD` only points at another one.
                if branch.get().symbolic_target_bytes().is_some() {
                    continue;
                }
                if let Ok(name) = branch.name() {
                    names.push(name.to_string());
                }
            }
            names.sort_by_key(|n| n.to_lowercase());
            Ok(names)
        };
        let local = names(BranchType::Local)?;
        let mut remote = names(BranchType::Remote)?;
        remote.retain(|r| short(r).is_some_and(|name| !local.iter().any(|l| l == name)));
        Ok(Branches {
            current: current_branch(&git)?,
            local,
            remote,
        })
    }

    /// Checks out a branch from [`Branches::local`] or [`Branches::remote`].
    /// Uncommitted changes come along, unless they'd be overwritten.
    pub fn switch(&self, name: &str) -> Result<()> {
        let _guard = self.lock();
        self.switch_to(name)
    }

    pub(crate) fn switch_to(&self, name: &str) -> Result<()> {
        let git = self.git()?;
        ready(&git)?;
        if let Ok(branch) = git.find_branch(name, BranchType::Local) {
            checkout(&git, branch.get().peel_to_commit()?.as_object(), true)?;
            return Ok(git.set_head(&format!("refs/heads/{name}"))?);
        }
        let theirs = git.find_branch(name, BranchType::Remote)?;
        let commit = theirs.get().peel_to_commit()?;
        let local = short(name).ok_or_else(|| Error::other(format!("No branch \"{name}\".")))?;
        checkout(&git, commit.as_object(), true)?;
        let mut branch = git.branch(local, &commit, false)?;
        branch.set_upstream(Some(name))?;
        Ok(git.set_head(&format!("refs/heads/{local}"))?)
    }

    /// Makes a branch at the last commit and switches to it.
    pub fn create_branch(&self, name: &str) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let name = name.trim();
        if name.starts_with('-') || name == "HEAD" || !Branch::name_is_valid(name)? {
            return Err(Error::other(format!(
                "\"{name}\" can't be a branch name. Try letters, digits, - and /."
            )));
        }
        if let Some(head) = head_commit(&git)? {
            git.branch(name, &head, false).map_err(|e| match e.code() {
                ErrorCode::Exists => Error::other(format!("There's already a branch \"{name}\".")),
                _ => e.into(),
            })?;
        }
        Ok(git.set_head(&format!("refs/heads/{name}"))?)
    }

    /// Deletes a branch here, not on the server. Fails with
    /// [`Error::Unmerged`] if that would lose commits, unless `anyway`.
    pub fn delete_branch(&self, name: &str, anyway: bool) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        let mut branch = git.find_branch(name, BranchType::Local)?;
        if !anyway {
            let mut walk = git.revwalk()?;
            walk.push(branch.get().peel_to_commit()?.id())?;
            walk.hide_glob("refs/remotes/*")?;
            for other in git.branches(Some(BranchType::Local))? {
                let (other, _) = other?;
                if other.name_bytes()? != name.as_bytes() {
                    walk.hide(other.get().peel_to_commit()?.id())?;
                }
            }
            let commits = walk.count();
            if commits > 0 {
                return Err(Error::Unmerged { commits });
            }
        }
        Ok(branch.delete()?)
    }
}

fn written(summary: &str, description: &str) -> Result<String> {
    match (summary.trim(), description.trim()) {
        ("", _) => Err(Error::other("Write what you changed first.")),
        (summary, "") => Ok(format!("{summary}\n")),
        (summary, description) => Ok(format!("{summary}\n\n{description}\n")),
    }
}

fn message(commit: &Commit<'_>) -> Message {
    let text = String::from_utf8_lossy(commit.message_bytes());
    let (summary, description) = text.trim().split_once('\n').unwrap_or((text.trim(), ""));
    Message {
        summary: summary.trim().to_string(),
        description: description.trim().to_string(),
    }
}

/// Whether a server branch has this commit, as far as is known here. If
/// that can't be found out, it counts as pushed.
fn pushed(git: &Repository, commit: &Commit<'_>) -> bool {
    !unpushed(git).is_ok_and(|ours| ours.contains(&commit.id()))
}

/// The last commit, if it's still only here.
fn not_pushed(git: &Repository) -> Result<Commit<'_>> {
    let last = head_commit(git)?.ok_or_else(|| Error::other("There's no commit yet."))?;
    if pushed(git, &last) {
        return Err(Error::other(
            "The last commit is already on the server, where others may have it. Make a new one instead.",
        ));
    }
    Ok(last)
}

/// Refuses while a merge, rebase or similar is unfinished.
pub(crate) fn ready(git: &Repository) -> Result<()> {
    if git.state() == RepositoryState::Merge {
        return Err(Error::other("Finish or cancel the merge first."));
    }
    if git.state() != RepositoryState::Clean || git.index()?.has_conflicts() {
        return Err(Error::other(
            "A rebase or similar was started here by another program. Finish it there first.",
        ));
    }
    Ok(())
}

pub(crate) fn current_branch(git: &Repository) -> Result<Option<String>> {
    // Read directly, since a new repository's branch has no commit yet.
    let head = git.find_reference("HEAD")?;
    let target = head.symbolic_target_bytes().unwrap_or_default();
    Ok(std::str::from_utf8(target)
        .ok()
        .and_then(|t| t.strip_prefix("refs/heads/"))
        .map(str::to_string))
}

/// `None` in a repository without commits.
pub(crate) fn head_commit(git: &Repository) -> Result<Option<Commit<'_>>> {
    match git.head() {
        Ok(head) => Ok(Some(head.peel_to_commit()?)),
        Err(e) if matches!(e.code(), ErrorCode::UnbornBranch | ErrorCode::NotFound) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The branch on the server that `branch` follows, and its last known commit.
pub(crate) fn upstream(git: &Repository, branch: &str) -> Option<(String, Oid)> {
    let branch = git.find_branch(branch, BranchType::Local).ok()?;
    let upstream = branch.upstream().ok()?;
    let id = upstream.get().peel_to_commit().ok()?.id();
    Some((upstream.name().ok()?.to_string(), id))
}

/// The remote `branch` follows, else `origin`, else the only one there is.
pub(crate) fn remote_name(git: &Repository, branch: Option<&str>) -> Result<String> {
    if let Some(branch) = branch
        && let Ok(name) = git.branch_upstream_remote(&format!("refs/heads/{branch}"))
        && let Ok(name) = name.as_str()
    {
        return Ok(name.to_string());
    }
    let remotes = git.remotes()?;
    let names: Vec<_> = remotes.iter().filter_map(|n| n.ok()).collect();
    names
        .iter()
        .find(|n| **n == "origin")
        .or(names.first())
        .map(|n| n.to_string())
        .ok_or_else(|| Error::other("This repository has no server to talk to."))
}

/// `origin/topic/x` → `topic/x`.
fn short(remote_branch: &str) -> Option<&str> {
    remote_branch.split_once('/').map(|(_, name)| name)
}

/// Commits on the current branch that no server branch has.
fn unpushed(git: &Repository) -> Result<std::collections::HashSet<Oid>> {
    let mut walk = git.revwalk()?;
    walk.push_head()?;
    walk.hide_glob("refs/remotes/*")?;
    Ok(walk.collect::<std::result::Result<_, _>>()?)
}

/// Moves the files, and the index if wanted, from the last commit to `to`,
/// carrying uncommitted changes along. If any would be overwritten, nothing
/// is touched.
pub(crate) fn checkout(git: &Repository, to: &Object<'_>, index: bool) -> Result<()> {
    let in_the_way = RefCell::new(Vec::new());
    let mut options = CheckoutBuilder::new();
    options
        .safe()
        .update_index(index)
        .overwrite_ignored(false)
        .notify_on(CheckoutNotificationType::CONFLICT)
        .notify(|_, path, _, _, _| {
            if let Some(path) = path {
                in_the_way.borrow_mut().push(path.display().to_string());
            }
            true
        });
    let done = git.checkout_tree(to, Some(&mut options));
    drop(options);
    let in_the_way = in_the_way.into_inner();
    match done {
        Err(_) if !in_the_way.is_empty() => Err(Error::InTheWay(in_the_way)),
        done => Ok(done?),
    }
}

pub(crate) fn signature(who: &Person) -> Result<Signature<'static>> {
    let (name, email) = (who.name.trim(), who.email.trim());
    if name.is_empty() || !email.contains('@') {
        return Err(Error::other(
            "Commits need your name and an email address first.",
        ));
    }
    Ok(Signature::now(name, email)?)
}

/// The working files, staged or not, against the last commit.
pub(crate) fn uncommitted<'a>(git: &'a Repository, options: &mut DiffOptions) -> Result<Diff<'a>> {
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true)
        .ignore_submodules(true);
    let tree = head_commit(git)?.map(|c| c.tree()).transpose()?;
    Ok(git.diff_tree_to_workdir_with_index(tree.as_ref(), Some(options))?)
}

fn status(delta: Delta) -> DiffStatus {
    match delta {
        Delta::Added | Delta::Untracked => DiffStatus::Added,
        Delta::Deleted => DiffStatus::Deleted,
        Delta::Renamed => DiffStatus::Renamed,
        Delta::Copied => DiffStatus::Copied,
        _ => DiffStatus::Modified,
    }
}

pub(crate) fn file_diffs(diff: &Diff<'_>) -> Result<Vec<FileDiff>> {
    let name = |file: git2::DiffFile<'_>| {
        file.path_bytes()
            .map(|p| String::from_utf8_lossy(p).into_owned())
    };
    let mut files = Vec::new();
    for i in 0..diff.deltas().len() {
        // Loading the content is what finds out whether it's binary.
        let mut patch = Patch::from_diff(diff, i)?;
        let Some(delta) = diff.get_delta(i) else {
            continue;
        };
        let (old, new) = (name(delta.old_file()), name(delta.new_file()));
        let mut file = FileDiff {
            old_path: old.clone().filter(|_| delta.status() == Delta::Renamed),
            path: new.or(old).unwrap_or_default(),
            status: status(delta.status()),
            additions: 0,
            deletions: 0,
            binary: patch.is_none(),
            patch: None,
            too_large: false,
        };
        if let Some(patch) = &mut patch {
            file.binary = patch.delta().flags().is_binary();
            (_, file.additions, file.deletions) = patch.line_stats()?;
            file.too_large = patch.size(true, true, false) > MAX_PATCH;
            if !file.binary && !file.too_large && patch.num_hunks() > 0 {
                let text = patch.to_buf()?;
                let text = String::from_utf8_lossy(&text);
                // After the header, like the forges' diffs.
                file.patch = text.find("\n@@").map(|at| text[at + 1..].to_string());
            }
        }
        files.push(file);
    }
    Ok(files)
}

fn person(who: &Signature<'_>) -> (String, String) {
    let text = |bytes| mergewell_model::plain_line(&String::from_utf8_lossy(bytes));
    (text(who.name_bytes()), text(who.email_bytes()))
}

/// The day it was written, where it was written.
pub(crate) fn day(commit: &Commit<'_>) -> String {
    let when = commit.author().when();
    // A crafted commit can claim any time.
    date(
        when.seconds()
            .saturating_add(i64::from(when.offset_minutes()) * 60),
    )
}
