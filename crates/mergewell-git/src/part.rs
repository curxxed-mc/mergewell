//! Committing or discarding only some of the lines changed in a file.
//!
//! The lines are picked from a diff on screen. If the file changed since it
//! was shown, that's noticed and nothing is done.

use std::path::Path;

use git2::build::CheckoutBuilder;
use git2::{Diff, DiffOptions, Index, IndexEntry, Oid, Patch, Repository, Tree};
use mergewell_model::{Direction, LineKind, Selection, build_patch, parse_file_patch};

use crate::files::inside;
use crate::local::{head_commit, ready, uncommitted};
use crate::stash::save_discarded;
use crate::{Error, LocalRepo, Result};

/// Some of the lines changed in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub path: String,
    /// The [`patch`](mergewell_model::FileDiff::patch) they were picked from.
    pub shown: String,
    /// Which of its [`lines`](mergewell_model::FileDiff::lines).
    pub lines: Vec<usize>,
}

impl LocalRepo {
    /// Undoes only these lines on disk. They're kept as a stash first.
    pub fn discard_lines(&self, part: &Part) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let head = head_tree(&git)?;
        // Discarding some is the same as only keeping the others.
        let rest = pick(&git, part, false)?;
        let after = with_patch(&git, &head, rest.as_deref())?;
        let before = on_disk(self, &head, &part.path)?;
        if before == after {
            return Err(Error::other("Pick the lines to discard first."));
        }
        let what = match part.lines.len() {
            1 => "1 line".to_string(),
            n => format!("{n} lines"),
        };
        save_discarded(&git, before, after, &format!("{what} in {}", part.path))?;
        put(self, &git, &git.find_tree(after)?, &part.path)
    }
}

/// `tree` with these parts of the files on disk.
pub(crate) fn with_parts(git: &Repository, tree: Oid, parts: &[Part]) -> Result<Oid> {
    parts.iter().try_fold(tree, |tree, part| {
        let patch = pick(git, part, true)?.ok_or_else(|| {
            Error::other(format!("No changed lines are picked in {}.", part.path))
        })?;
        with_patch(git, &git.find_tree(tree)?, Some(&patch))
    })
}

/// A patch with only the picked changes, or with only the others. `None` if
/// that's no change at all.
fn pick(git: &Repository, part: &Part, picked: bool) -> Result<Option<String>> {
    let stale = || {
        Error::other(format!(
            "{} changed since you picked lines in it. Look at it again.",
            part.path
        ))
    };
    let mut options = DiffOptions::new();
    options.pathspec(&part.path)?.disable_pathspec_match(true);
    let diff = uncommitted(git, &mut options)?;
    let mut patch = Patch::from_diff(&diff, 0)
        .map_err(|_| stale())?
        .ok_or_else(stale)?;
    let text = patch.to_buf()?;
    // Decoding it loosely would change the file's other bytes.
    let text = std::str::from_utf8(&text).map_err(|_| {
        Error::other(format!(
            "{} isn't UTF-8 text, so it can only be used as a whole.",
            part.path
        ))
    })?;
    let at = text.find("\n@@").ok_or_else(stale)?;
    if text[at + 1..] != part.shown {
        return Err(stale());
    }
    let mut patch = parse_file_patch(text).ok_or_else(stale)?;
    // Counts like the lines shown: the header and the note about a missing
    // newline are lines of their own there.
    let mut at = 0;
    patch.hunks.iter_mut().for_each(|hunk| {
        at += 1;
        hunk.lines.retain_mut(|line| {
            let wanted = part.lines.contains(&at) == picked;
            at += 1 + usize::from(line.no_newline);
            if !wanted && line.kind == LineKind::Removed {
                line.kind = LineKind::Context;
            }
            wanted || line.kind != LineKind::Added
        });
    });
    let all = Selection::Hunks((0..patch.hunks.len()).collect());
    Ok(build_patch(
        &patch.header,
        &patch.hunks,
        &all,
        Direction::Stage,
    ))
}

fn with_patch(git: &Repository, tree: &Tree<'_>, patch: Option<&str>) -> Result<Oid> {
    let Some(patch) = patch else {
        return Ok(tree.id());
    };
    let diff = Diff::from_buffer(patch.as_bytes())?;
    Ok(git.apply_to_tree(tree, &diff, None)?.write_tree_to(git)?)
}

/// The last commit's files. Empty before the first one.
pub(crate) fn head_tree(git: &Repository) -> Result<Tree<'_>> {
    Ok(match head_commit(git)? {
        Some(head) => head.tree()?,
        None => git.find_tree(git.treebuilder(None)?.write()?)?,
    })
}

/// `tree` with this file as it is on disk.
pub(crate) fn on_disk(repo: &LocalRepo, tree: &Tree<'_>, path: &str) -> Result<Oid> {
    // The file goes through a copy of the index that's never saved.
    let git = repo.git()?;
    let mut files = Index::new()?;
    files.read_tree(tree)?;
    if std::fs::symlink_metadata(repo.dir().join(path)).is_ok_and(|m| !m.is_dir()) {
        files.add(&added(&mut git.index()?, path)?)?;
    } else {
        files.remove_path(Path::new(path))?;
    }
    Ok(files.write_tree_to(&git)?)
}

/// Adds a file on disk to the index.
pub(crate) fn added(index: &mut Index, path: &str) -> Result<IndexEntry> {
    let path = Path::new(path);
    index.add_path(path)?;
    index
        .get_path(path, 0)
        .ok_or_else(|| Error::other(format!("Couldn't add {}.", path.display())))
}

/// Makes this file on disk what it is in `tree`, whatever it is now.
pub(crate) fn put(repo: &LocalRepo, git: &Repository, tree: &Tree<'_>, path: &str) -> Result<()> {
    if tree.get_path(Path::new(path)).is_err() {
        let full = inside(repo.dir(), path)?;
        return match std::fs::remove_file(&full) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(path)(e)),
            _ => Ok(()),
        };
    }
    let mut checkout = CheckoutBuilder::new();
    checkout
        .force()
        .update_index(false)
        .disable_pathspec_match(true)
        .path(path)?;
    Ok(git.checkout_tree(tree.as_object(), Some(&mut checkout))?)
}
