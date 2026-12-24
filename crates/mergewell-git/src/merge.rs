//! Combining two branches, and settling what both of them changed.
//!
//! A merge that stops at conflicts is an ordinary unfinished Git merge on
//! disk, so it's still there after the app was closed.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use git2::build::CheckoutBuilder;
use git2::{
    BranchType, CheckoutNotificationType, Commit, Delta, Diff, DiffFindOptions, DiffOptions,
    ErrorCode, Index, IndexConflict, IndexEntry, ObjectType, Oid, Repository, RepositoryState,
};
use mergewell_model::Person;
use mergewell_model::conflict::{
    Pick, Region, merged_name, parse_conflict_markers, resolve_regions,
};

use crate::files::{MAX_TEXT, inside};
use crate::local::{checkout, current_branch, head_commit, ready, signature};
use crate::part::{added, head_tree, put};
use crate::{Error, LocalRepo, Result};

/// Where an index entry keeps which side of a conflict it is.
const STAGE: u16 = 0x3000;
const BASE: u16 = 1 << 12;
const MINE: u16 = 2 << 12;
const INCOMING: u16 = 3 << 12;
const SUBMODULE: u32 = 0o160000;

/// What a pull or merge did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Joined {
    UpToDate,
    /// This many commits came in.
    Updated {
        commits: usize,
    },
    /// The same, combined with commits that only exist here.
    Merged {
        commits: usize,
    },
    /// Both sides have new commits. Nothing changed here: do it again with
    /// an author to combine them.
    Diverged {
        ahead: usize,
        behind: usize,
    },
    /// Both changed the same lines in this many files. They're waiting to be
    /// resolved: see [`Overview::merging`](crate::Overview::merging).
    Conflicts {
        files: usize,
    },
}

/// A merge that isn't finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merging {
    /// The branch that's coming in.
    pub incoming: String,
    /// Files still to resolve.
    pub conflicts: Vec<String>,
}

/// A file both sides changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Whether each side still has the file. If one doesn't, the question is
    /// whether to keep it.
    pub mine: bool,
    pub incoming: bool,
    /// Whether it was there before both changes.
    pub base: bool,
    /// The text, split where there's something to pick. `None` if it isn't
    /// text, is too big, or has no conflict markers left.
    pub regions: Option<Vec<Region>>,
    /// Identifies the text the regions are from.
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Mine,
    Incoming,
}

impl LocalRepo {
    /// Merges a branch from [`Branches::local`](crate::Branches::local) or
    /// [`Branches::remote`](crate::Branches::remote) into the checked-out
    /// one. Making a commit takes a `merger` to do it as.
    pub fn merge(&self, name: &str, merger: Option<&Person>) -> Result<Joined> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let into = current_branch(&git)?
            .ok_or_else(|| Error::other("Switch to a branch before merging."))?;
        let ours = head_commit(&git)?
            .ok_or_else(|| Error::other("Make a first commit before merging."))?;
        let (branch, what) = match git.find_branch(name, BranchType::Local) {
            Ok(branch) => (branch, format!("branch '{name}'")),
            Err(e) if e.code() == ErrorCode::NotFound => (
                git.find_branch(name, BranchType::Remote)?,
                format!("remote-tracking branch '{name}'"),
            ),
            Err(e) => return Err(e.into()),
        };
        let theirs = branch.get().peel_to_commit()?;
        self.join(&git, &into, &ours, &theirs, &what, merger)
    }

    /// Brings `theirs` into the checked-out branch `into`, which is at `ours`.
    pub(crate) fn join(
        &self,
        git: &Repository,
        into: &str,
        ours: &Commit<'_>,
        theirs: &Commit<'_>,
        what: &str,
        merger: Option<&Person>,
    ) -> Result<Joined> {
        let refname = format!("refs/heads/{into}");
        let (ahead, behind) = git.graph_ahead_behind(ours.id(), theirs.id())?;
        if behind == 0 {
            return Ok(Joined::UpToDate);
        }
        if ahead == 0 {
            checkout(git, theirs.as_object(), true)?;
            let log = format!("merge {what}: Fast-forward");
            git.reference(&refname, theirs.id(), true, &log)?;
            return Ok(Joined::Updated { commits: behind });
        }
        let base = git
            .merge_base(ours.id(), theirs.id())
            .map_err(|e| match e.code() {
                ErrorCode::NotFound => Error::other(
                    "These branches have no commit in common, so they can't be merged.",
                ),
                _ => e.into(),
            })?;
        let Some(merger) = merger else {
            return Ok(Joined::Diverged { ahead, behind });
        };
        let who = signature(merger)?;
        let message = match into {
            "main" | "master" => format!("Merge {what}\n"),
            into => format!("Merge {what} into {into}\n"),
        };
        // Worked out in memory first. Without conflicts, uncommitted changes
        // that aren't in the way can stay.
        let mut merged = git.merge_commits(ours, theirs, None)?;
        if merged.has_conflicts() {
            let files = self.stop_at_conflicts(git, base, ours, theirs, &message)?;
            return Ok(Joined::Conflicts { files });
        }
        let tree = git.find_tree(merged.write_tree_to(git)?)?;
        // On no branch until the files are in place.
        let id = git.commit(None, &who, &who, &message, &tree, &[ours, theirs])?;
        checkout(git, git.find_commit(id)?.as_object(), true)?;
        git.reference(&refname, id, true, &format!("merge {what}"))?;
        Ok(Joined::Merged { commits: behind })
    }

    /// Starts a merge on disk and leaves it for the user to resolve.
    fn stop_at_conflicts(
        &self,
        git: &Repository,
        base: Oid,
        ours: &Commit<'_>,
        theirs: &Commit<'_>,
        message: &str,
    ) -> Result<usize> {
        // So that everything that changes from here on is part of the merge,
        // and cancelling it can't lose anything else.
        if !self.changes()?.is_empty() {
            return Err(Error::StashFirst);
        }
        let in_the_way = RefCell::new(Vec::new());
        let mut options = CheckoutBuilder::new();
        options
            .safe()
            .overwrite_ignored(false)
            .conflict_style_diff3(true)
            .our_label("yours")?
            .their_label("incoming")?
            .ancestor_label("before")?
            .notify_on(CheckoutNotificationType::CONFLICT)
            .notify(|_, path, _, _, _| {
                if let Some(path) = path {
                    in_the_way.borrow_mut().push(path.display().to_string());
                }
                true
            });
        let incoming = git.find_annotated_commit(theirs.id())?;
        let started = git.merge(&[&incoming], None, Some(&mut options));
        drop(options);
        if let Err(e) = started {
            git.cleanup_state()?;
            let in_the_way = in_the_way.into_inner();
            return Err(match in_the_way.is_empty() {
                true => e.into(),
                false => Error::InTheWay(in_the_way),
            });
        }
        let note = git.path().join("MERGE_MSG");
        std::fs::write(note, message).map_err(Error::io("MERGE_MSG"))?;
        let mut index = git.index()?;
        rejoin_renamed(git, &mut index, base, ours, theirs)?;
        index.write()?;
        Ok(conflicting(&index)?.len())
    }

    /// A file from [`Merging::conflicts`].
    pub fn conflict(&self, path: &str) -> Result<Conflict> {
        let git = self.git()?;
        let sides = sides(&git.index()?, path)?;
        let text = self.conflicted_text(path)?;
        let version = Oid::hash_object(ObjectType::Blob, text.as_deref().unwrap_or("").as_bytes())?;
        let both = sides.our.is_some() && sides.their.is_some();
        Ok(Conflict {
            mine: sides.our.is_some(),
            incoming: sides.their.is_some(),
            base: sides.ancestor.is_some(),
            regions: text
                .filter(|_| both)
                .and_then(|t| parse_conflict_markers(&t)),
            version: version.to_string(),
        })
    }

    /// The file as it is on disk, if it's text that can be shown.
    fn conflicted_text(&self, path: &str) -> Result<Option<String>> {
        // A link isn't followed, so it has no text either.
        let Ok(full) = inside(self.dir(), path) else {
            return Ok(None);
        };
        match std::fs::metadata(&full) {
            Ok(about) if about.is_file() && about.len() <= MAX_TEXT => {}
            _ => return Ok(None),
        }
        let bytes = std::fs::read(&full).map_err(Error::io(path))?;
        Ok(String::from_utf8(bytes).ok().filter(|t| !t.contains('\0')))
    }

    /// Resolves a file with a pick for each of its conflicts, in order.
    /// `version` is the [`Conflict::version`] they were picked from.
    pub fn resolve_picks(&self, path: &str, version: &str, picks: &[Pick]) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        let mut index = git.index()?;
        sides(&index, path)?;
        let stale = || Error::other(format!("{path} changed since. Look at it again."));
        let text = self.conflicted_text(path)?.ok_or_else(stale)?;
        if Oid::hash_object(ObjectType::Blob, text.as_bytes())?.to_string() != version {
            return Err(stale());
        }
        let regions = parse_conflict_markers(&text).ok_or_else(stale)?;
        let picks: Vec<_> = picks.iter().copied().map(Some).collect();
        let resolved = resolve_regions(&regions, &picks)
            .ok_or_else(|| Error::other("Pick a version for each conflict first."))?;
        self.replace(&inside(self.dir(), path)?, path, &resolved)?;
        added(&mut index, path)?;
        Ok(index.write()?)
    }

    /// Resolves a whole file with one side's version of it. If that side
    /// deleted the file, so does this.
    pub fn resolve_side(&self, path: &str, side: Side) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        let mut index = git.index()?;
        let sides = sides(&index, path)?;
        let chosen = match side {
            Side::Mine => sides.our,
            Side::Incoming => sides.their,
        };
        let submodule = chosen.as_ref().is_some_and(|e| e.mode == SUBMODULE);
        let mut only = Index::new()?;
        index.conflict_remove(Path::new(path))?;
        if let Some(entry) = chosen {
            let entry = staged(entry, path, 0);
            only.add(&entry)?;
            index.add(&entry)?;
        }
        if !submodule {
            let tree = git.find_tree(only.write_tree_to(&git)?)?;
            put(self, &git, &tree, path)?;
        }
        Ok(index.write()?)
    }

    /// Takes a file as it is on disk, after editing it by hand.
    pub fn mark_resolved(&self, path: &str) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        let mut index = git.index()?;
        sides(&index, path)?;
        let text = self.conflicted_text(path)?;
        if text.is_some_and(|t| parse_conflict_markers(&t).is_some()) {
            return Err(Error::other(format!(
                "{path} still has conflict markers (<<<<<<< and >>>>>>>)."
            )));
        }
        if self.dir().join(path).symlink_metadata().is_ok() {
            added(&mut index, path)?;
        } else {
            index.conflict_remove(Path::new(path))?;
        }
        Ok(index.write()?)
    }

    /// Commits the merge once every conflict is resolved. Edits made
    /// meanwhile to the files it touches are part of it, others aren't.
    pub fn finish_merge(&self, author: &Person) -> Result<String> {
        let _guard = self.lock();
        let mut git = self.git()?;
        merging(&git)?;
        let who = signature(author)?;
        let mut incoming = Vec::new();
        git.mergehead_foreach(|id| {
            incoming.push(*id);
            true
        })?;
        let mut index = git.index()?;
        if index.has_conflicts() {
            return Err(Error::other("Resolve every conflict first."));
        }
        let involved = involved(&git, &index)?;
        let mut options = DiffOptions::new();
        options.ignore_submodules(true);
        let edited = paths(&git.diff_index_to_workdir(Some(&index), Some(&mut options))?);
        for path in edited.intersection(&involved) {
            match self.dir().join(path).symlink_metadata() {
                Ok(_) => index.add_path(path)?,
                Err(_) => index.remove_path(path)?,
            }
        }
        let tree = git.find_tree(index.write_tree()?)?;
        let mut parents: Vec<Commit<'_>> = head_commit(&git)?.into_iter().collect();
        for id in incoming {
            parents.push(git.find_commit(id)?);
        }
        let message = git2::message_prettify(git.message()?, Some(b'#'))?;
        let parents: Vec<_> = parents.iter().collect();
        let id = git.commit(Some("HEAD"), &who, &who, &message, &tree, &parents)?;
        index.write()?;
        git.cleanup_state()?;
        Ok(id.to_string())
    }

    /// Puts every file the merge touches back as it was before.
    pub fn cancel_merge(&self) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        merging(&git)?;
        let mut index = git.index()?;
        let involved = involved(&git, &index)?;
        for path in &involved {
            if index.conflict_get(path).is_ok() {
                index.conflict_remove(path)?;
            }
        }
        // Without a path this would be about all files.
        if !involved.is_empty() {
            // Files that only came with the merge aren't in the last commit
            // and may not be in the index any more, so they count as untracked.
            let mut options = CheckoutBuilder::new();
            options.force().remove_untracked(true);
            options.disable_pathspec_match(true);
            for path in &involved {
                options.path(path)?;
            }
            index.write()?;
            git.checkout_tree(head_tree(&git)?.as_object(), Some(&mut options))?;
            // That skips files which are right on disk but not in the index.
            let head = head_commit(&git)?;
            git.reset_default(head.as_ref().map(|c| c.as_object()), &involved)?;
        }
        Ok(git.cleanup_state()?)
    }
}

/// The merge that's going on, if there is one.
pub(crate) fn unfinished_merge(git: &Repository) -> Result<Option<Merging>> {
    if git.state() != RepositoryState::Merge {
        return Ok(None);
    }
    let message = git.message().unwrap_or_default();
    let incoming = match message.lines().next().map(merged_name) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => "another branch".into(),
    };
    Ok(Some(Merging {
        incoming,
        conflicts: conflicting(&git.index()?)?,
    }))
}

fn merging(git: &Repository) -> Result<()> {
    match git.state() {
        RepositoryState::Merge => Ok(()),
        _ => Err(Error::other("There's no merge going on here.")),
    }
}

fn sides(index: &Index, path: &str) -> Result<IndexConflict> {
    index
        .conflict_get(Path::new(path))
        .map_err(|e| match e.code() {
            ErrorCode::NotFound => Error::other(format!("{path} is resolved already.")),
            _ => e.into(),
        })
}

fn conflicting(index: &Index) -> Result<Vec<String>> {
    Ok(conflicts(index)?
        .into_iter()
        .map(|(path, _)| path)
        .collect())
}

fn conflicts(index: &Index) -> Result<Vec<(String, IndexConflict)>> {
    let mut found = Vec::new();
    for conflict in index.conflicts()? {
        let conflict = conflict?;
        let sides = [&conflict.our, &conflict.their, &conflict.ancestor];
        let path = sides
            .into_iter()
            .flatten()
            .next()
            .map(|e| String::from_utf8_lossy(&e.path).into_owned());
        if let Some(path) = path {
            found.push((path, conflict));
        }
    }
    Ok(found)
}

/// The files that are different because of the merge.
fn involved(git: &Repository, index: &Index) -> Result<BTreeSet<PathBuf>> {
    let diff = git.diff_tree_to_index(Some(&head_tree(git)?), Some(index), None)?;
    let mut all = paths(&diff);
    all.extend(conflicting(index)?.into_iter().map(PathBuf::from));
    Ok(all)
}

fn paths(diff: &Diff<'_>) -> BTreeSet<PathBuf> {
    diff.deltas()
        .flat_map(|d| [d.old_file().path(), d.new_file().path()])
        .flatten()
        .map(Path::to_path_buf)
        .collect()
}

fn staged(mut entry: IndexEntry, path: &str, stage: u16) -> IndexEntry {
    entry.path = path.into();
    entry.flags = (entry.flags & !STAGE) | stage;
    entry
}

/// When one side renamed a file, libgit2 leaves its conflict in two: the old
/// name looks deleted and the new one looks new. This makes them one again,
/// under the new name, which is where the text with both versions is.
fn rejoin_renamed(
    git: &Repository,
    index: &mut Index,
    base: Oid,
    ours: &Commit<'_>,
    theirs: &Commit<'_>,
) -> Result<()> {
    let base = git.find_commit(base)?.tree()?;
    for (side, stage) in [(ours, MINE), (theirs, INCOMING)] {
        let mut diff = git.diff_tree_to_tree(Some(&base), Some(&side.tree()?), None)?;
        diff.find_similar(Some(DiffFindOptions::new().renames(true)))?;
        for delta in diff.deltas().filter(|d| d.status() == Delta::Renamed) {
            let (Some(old), Some(new)) = (delta.old_file().path(), delta.new_file().path()) else {
                continue;
            };
            let Some(new_name) = new.to_str() else {
                continue;
            };
            let (Ok(before), Ok(after)) = (index.conflict_get(old), index.conflict_get(new)) else {
                continue;
            };
            let other = match stage {
                MINE if before.our.is_none() && after.their.is_none() => (before.their, INCOMING),
                INCOMING if before.their.is_none() && after.our.is_none() => (before.our, MINE),
                _ => continue,
            };
            let (Some(other), other_stage) = other else {
                continue;
            };
            let Some(ancestor) = before.ancestor else {
                continue;
            };
            index.conflict_remove(old)?;
            index.add(&staged(ancestor, new_name, BASE))?;
            index.add(&staged(other, new_name, other_stage))?;
        }
    }
    // Both sides moved it away: there's nothing left to ask.
    for (path, sides) in conflicts(index)? {
        if sides.our.is_none() && sides.their.is_none() {
            index.conflict_remove(Path::new(&path))?;
        }
    }
    Ok(())
}
