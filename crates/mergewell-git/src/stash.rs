//! Uncommitted changes put aside. They're ordinary Git stashes, named like
//! the desktop app's, and discarding something makes one as a backup.

use git2::{Commit, DiffOptions, ErrorCode, Index, Oid, Repository, Signature, StashFlags, Tree};
use mergewell_model::FileDiff;

use crate::local::{checkout, current_branch, day, file_diffs, head_commit, ready};
use crate::part::{head_tree, put};
use crate::{Error, LocalRepo, Result};

/// These are the desktop app's too (`mergewell-core`, `branches.rs`).
const PREFIX: &str = "mergewell: ";
const DISCARDED: &str = "mergewell discarded: ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    pub id: String,
    pub branch: Option<String>,
    /// What was discarded, or the message another program gave it. Empty
    /// for changes this app or the desktop app put aside.
    pub label: String,
    pub date: String,
    /// A backup of something discarded.
    pub discarded: bool,
}

impl LocalRepo {
    /// Puts every uncommitted change aside, new files too.
    pub fn stash(&self) -> Result<()> {
        let _guard = self.lock();
        self.put_aside().map(|_| ())
    }

    fn put_aside(&self) -> Result<Oid> {
        let mut git = self.git()?;
        ready(&git)?;
        if head_commit(&git)?.is_none() {
            return Err(Error::other("Make a first commit before stashing."));
        }
        let branch = current_branch(&git)?.unwrap_or_else(|| "HEAD".into());
        git.stash_save(
            &stasher()?,
            &format!("{PREFIX}{branch}"),
            Some(StashFlags::INCLUDE_UNTRACKED),
        )
        .map_err(|e| match e.code() {
            ErrorCode::NotFound => Error::other("There's nothing to stash."),
            _ => e.into(),
        })
    }

    /// Puts changes aside, then switches. If that fails they come back.
    pub fn stash_and_switch(&self, name: &str) -> Result<()> {
        let _guard = self.lock();
        let stash = self.put_aside()?;
        let switched = self.switch_to(name);
        if switched.is_err() {
            self.bring_back(stash)?;
        }
        switched
    }

    /// The newest first.
    pub fn stashes(&self) -> Result<Vec<Stash>> {
        let mut git = self.git()?;
        let found = list(&mut git)?;
        found
            .into_iter()
            .map(|(id, message)| {
                let date = day(&git.find_commit(id)?);
                Ok(described(id, &message, date))
            })
            .collect()
    }

    pub fn stash_diff(&self, id: &str) -> Result<Vec<FileDiff>> {
        let git = self.git()?;
        let stash = git.find_commit(Oid::from_str(id)?)?;
        let base = stash.parent(0)?.tree()?;
        let all = git.find_tree(everything(&git, &stash)?)?;
        let mut diff = git.diff_tree_to_tree(Some(&base), Some(&all), None)?;
        diff.find_similar(None)?;
        file_diffs(&diff)
    }

    /// Puts a stash's changes back on top of the files as they are now, and
    /// drops it. If they don't fit, nothing is touched.
    pub fn restore_stash(&self, id: &str) -> Result<()> {
        let _guard = self.lock();
        self.bring_back(Oid::from_str(id)?)
    }

    pub fn drop_stash(&self, id: &str) -> Result<()> {
        let _guard = self.lock();
        drop_it(&mut self.git()?, Oid::from_str(id)?)
    }

    fn bring_back(&self, id: Oid) -> Result<()> {
        let mut git = self.git()?;
        ready(&git)?;
        let discarded = list(&mut git)?
            .iter()
            .any(|(i, message)| *i == id && message.contains(DISCARDED));
        if discarded {
            self.undo_discard(&git, id)?;
        } else {
            self.unstash(&git, id)?;
        }
        drop_it(&mut git, id)
    }

    /// Not libgit2's own way of doing it: that writes the new files before
    /// it knows whether the others fit, and refuses when anything is staged.
    fn unstash(&self, git: &Repository, id: Oid) -> Result<()> {
        let stash = git.find_commit(id)?;
        let base = stash.parent(0)?.tree()?;
        let all = git.find_tree(everything(git, &stash)?)?;
        let mut merged = git.merge_trees(&base, &head_tree(git)?, &all, None)?;
        if merged.has_conflicts() {
            return Err(Error::other(
                "The files changed too much since this was stashed. Switch to the branch it's from, or look at the stash and redo it by hand.",
            ));
        }
        let tree = git.find_tree(merged.write_tree_to(git)?)?;
        checkout(git, tree.as_object(), false)
    }

    /// What was discarded can be part of a file that has other changes, so
    /// this puts back the whole file, if it's still as discarding left it.
    fn undo_discard(&self, git: &Repository, id: Oid) -> Result<()> {
        let backup = git.find_commit(id)?;
        let (before, after) = (backup.tree()?, backup.parent(1)?.tree()?);
        let diff = git.diff_tree_to_tree(Some(&after), Some(&before), None)?;
        let paths: Vec<String> = diff
            .deltas()
            .filter_map(|d| Some(d.new_file().path()?.to_str()?.to_string()))
            .collect();
        for path in &paths {
            let mut options = DiffOptions::new();
            options
                .include_untracked(true)
                .recurse_untracked_dirs(true)
                .pathspec(path)?
                .disable_pathspec_match(true);
            let edited = git.diff_tree_to_workdir(Some(&after), Some(&mut options))?;
            if edited.deltas().len() > 0 {
                return Err(Error::other(format!(
                    "{path} was changed since. Bringing this back would overwrite that."
                )));
            }
        }
        paths
            .iter()
            .try_for_each(|path| put(self, git, &before, path))
    }
}

/// Saves what discarding is about to lose: the files `before` it, and as
/// it's going to leave them. The desktop app can bring these back too.
pub(crate) fn save_discarded(git: &Repository, before: Oid, after: Oid, label: &str) -> Result<()> {
    let who = stasher()?;
    let commit = |tree: Oid, message: &str, parents: &[&Commit<'_>]| -> Result<Commit<'_>> {
        let tree = git.find_tree(tree)?;
        Ok(git.find_commit(git.commit(None, &who, &who, message, &tree, parents)?)?)
    };
    let message = format!("{DISCARDED}{label}");
    let base = match head_commit(git)? {
        Some(head) => head,
        // A stash needs a commit to be on.
        None => commit(head_tree(git)?.id(), "Before the first commit", &[])?,
    };
    let after = commit(after, &message, &[&base])?;
    let backup = commit(before, &message, &[&base, &after])?;
    // The list of stashes is this reference's log.
    git.reference_ensure_log("refs/stash")?;
    git.reference("refs/stash", backup.id(), true, &message)?;
    Ok(())
}

pub(crate) fn list(git: &mut Repository) -> Result<Vec<(Oid, String)>> {
    let mut found = Vec::new();
    git.stash_foreach(|_, message, id| {
        found.push((*id, message.to_string()));
        true
    })?;
    Ok(found)
}

fn drop_it(git: &mut Repository, id: Oid) -> Result<()> {
    let at = list(git)?
        .iter()
        .position(|(i, _)| *i == id)
        .ok_or_else(|| Error::other("That stash is gone."))?;
    Ok(git.stash_drop(at)?)
}

/// A stash's files, with the new ones, which Git keeps separately.
fn everything(git: &Repository, stash: &Commit<'_>) -> Result<Oid> {
    let mut files = Index::new()?;
    files.read_tree(&stash.tree()?)?;
    if let Ok(new) = stash.parent(2) {
        add_all(&mut files, &new.tree()?)?;
    }
    Ok(files.write_tree_to(git)?)
}

fn add_all(files: &mut Index, tree: &Tree<'_>) -> Result<()> {
    let mut new = Index::new()?;
    new.read_tree(tree)?;
    for entry in new.iter() {
        files.add(&entry)?;
    }
    Ok(())
}

/// `On main: mergewell: main` or `WIP on main: abc1234 Fix it`.
fn described(id: Oid, message: &str, date: String) -> Stash {
    let discarded = message.split_once(DISCARDED).map(|(_, what)| what);
    let on = |head: &str| {
        let branch = head.strip_prefix("WIP on ").or(head.strip_prefix("On "));
        branch.map(str::to_string)
    };
    let (branch, label) = match (discarded, message.split_once(": ")) {
        (Some(what), _) => (None, what),
        (None, Some((head, rest))) if on(head).is_some() => (on(head), rest),
        _ => (None, message),
    };
    let label = if label.starts_with(PREFIX) { "" } else { label };
    Stash {
        id: id.to_string(),
        branch,
        label: label.to_string(),
        date,
        discarded: discarded.is_some(),
    }
}

/// Stashes stay on this device, so they don't need a real name.
fn stasher() -> Result<Signature<'static>> {
    Ok(Signature::now("Mergewell", "mergewell@localhost")?)
}
