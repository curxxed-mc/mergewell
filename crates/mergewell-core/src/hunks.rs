//! A file's staged and unstaged diffs, and staging, unstaging or discarding
//! parts of them: whole hunks or single lines, the way `git add -p` does.
//!
//! Every change goes through `git apply` with a patch built from the hunks
//! as they were shown ([`build_patch`]). It's checked first, so a file that
//! changed since its diff was read is refused instead of half-applied.

use crate::branches::DiscardAfter;
use crate::diff::{self, FilePatch, Selection};
use crate::{
    ChangeKind, Direction, Error, FileChange, FileDiff, Repository, Result, build_patch,
    parse_file_patch,
};

/// The flags every diff here uses. A patch built from what's shown only
/// applies if it was made with exactly these: same context size, same path
/// prefixes whatever the user's `diff.noprefix`/`diff.mnemonicPrefix`.
const DIFF_FLAGS: &[&str] = &[
    "--no-color",
    "--no-ext-diff",
    "--find-renames",
    "--unified=3",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// One side of a file's uncommitted changes, ready to show and act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingDiff {
    /// For display: status, counts and the patch text.
    pub file: FileDiff,
    /// The hunks, for staging, unstaging or discarding parts of them.
    /// `None` when that's not possible: binary or non-UTF-8 content, no
    /// textual changes (a pure rename or mode change).
    pub patch: Option<FilePatch>,
}

impl Repository {
    /// The changes not staged yet: index → working tree. An untracked file
    /// shows as entirely added.
    pub fn unstaged_diff(&self, change: &FileChange) -> Result<Option<WorkingDiff>> {
        let mut args = vec!["-c", "core.quotePath=false", "diff"];
        args.extend(DIFF_FLAGS);
        if change.unstaged == Some(ChangeKind::Untracked) {
            // Exits 1 when the files differ, which they always do here.
            args.extend(["--no-index", "--", "/dev/null", change.path.as_str()]);
            let out = self.git_raw(&args, None, &[0, 1])?;
            return Ok(pick(&out, change));
        }
        args.push("--");
        args.extend(paths(change));
        Ok(pick(&self.git_raw(&args, None, &[0])?, change))
    }

    /// The changes staged for the next commit: HEAD → index. Before the
    /// first commit, everything staged counts as added.
    pub fn staged_diff(&self, change: &FileChange) -> Result<Option<WorkingDiff>> {
        let mut args = vec!["-c", "core.quotePath=false", "diff", "--cached"];
        args.extend(DIFF_FLAGS);
        args.push("--");
        args.extend(paths(change));
        Ok(pick(&self.git_raw(&args, None, &[0])?, change))
    }

    /// Stages `selection` of the unstaged diff `patch` (as it was shown).
    /// Returns `false` if that selection changes nothing.
    pub fn stage_hunks(
        &self,
        change: &FileChange,
        patch: &FilePatch,
        selection: &Selection,
    ) -> Result<bool> {
        let Some(text) = build_patch(&patch.header, &patch.hunks, selection, Direction::Stage)
        else {
            return Ok(false);
        };
        self.ensure_shown(change, patch, Side::Unstaged)?;
        // `git apply --cached` needs an index entry: mark an untracked file
        // as intent-to-add first, and take that back if the patch fails.
        let untracked = change.unstaged == Some(ChangeKind::Untracked);
        if untracked {
            self.git(&["add", "--intent-to-add", "--", &change.path])?;
        }
        let result = self.apply(&text, &["--cached"]);
        if result.is_err() && untracked {
            let _ = self.git(&["rm", "--cached", "--quiet", "--", &change.path]);
        }
        result.map(|()| true)
    }

    /// Takes `selection` of the staged diff `patch` back out of the index,
    /// leaving the working tree alone. Unstaging all of a new file makes it
    /// untracked again. Returns `false` if that selection changes nothing.
    pub fn unstage_hunks(
        &self,
        change: &FileChange,
        patch: &FilePatch,
        selection: &Selection,
    ) -> Result<bool> {
        let Some(text) = build_patch(&patch.header, &patch.hunks, selection, Direction::Unstage)
        else {
            return Ok(false);
        };
        self.ensure_shown(change, patch, Side::Staged)?;
        self.apply(&text, &["--cached", "--reverse"]).map(|()| true)
    }

    /// Throws away `selection` of the unstaged diff `patch` from the working
    /// tree, after saving the file as it is now as a discard backup, so
    /// [`Repository::undo_discard`] brings it back exactly. Returns `false`
    /// if that selection changes nothing.
    pub fn discard_hunks(
        &self,
        change: &FileChange,
        patch: &FilePatch,
        selection: &Selection,
    ) -> Result<bool> {
        let Some(text) = build_patch(&patch.header, &patch.hunks, selection, Direction::Discard)
        else {
            return Ok(false);
        };
        let args = ["--reverse"];
        // Refuse a stale diff before saving anything.
        self.ensure_shown(change, patch, Side::Unstaged)?;
        self.check(&text, &args)?;
        let what = match selection {
            Selection::Hunks(list) if list.len() == 1 => "1 hunk".to_string(),
            Selection::Hunks(list) => format!("{} hunks", list.len()),
            Selection::Lines { lines, .. } if lines.len() == 1 => "1 line".to_string(),
            Selection::Lines { lines, .. } => format!("{} lines", lines.len()),
        };
        self.save_discard_backup(
            std::slice::from_ref(&change.path),
            &format!("{what} in {}", change.path),
            DiscardAfter::Reversed(&text),
        )?;
        self.git_raw(&apply_args(&args, false), Some(text.as_bytes()), &[0])?;
        Ok(true)
    }

    /// Refuses to act on a diff that no longer matches the file: `git apply
    /// --check` alone misses this when only the working tree changed (the
    /// index a staging patch applies to is still the same).
    fn ensure_shown(&self, change: &FileChange, shown: &FilePatch, side: Side) -> Result<()> {
        let now = match side {
            Side::Unstaged => self.unstaged_diff(change)?,
            Side::Staged => self.staged_diff(change)?,
        };
        if now
            .and_then(|d| d.patch)
            .is_some_and(|p| p.hunks == shown.hunks)
        {
            Ok(())
        } else {
            Err(stale("the diff on screen is out of date"))
        }
    }

    /// Checks `patch` applies cleanly, then applies it; never half of it.
    fn apply(&self, patch: &str, args: &[&str]) -> Result<()> {
        self.check(patch, args)?;
        self.git_raw(&apply_args(args, false), Some(patch.as_bytes()), &[0])?;
        Ok(())
    }

    /// `git apply --check`, with a failure explained in plain words.
    fn check(&self, patch: &str, args: &[&str]) -> Result<()> {
        self.git_raw(&apply_args(args, true), Some(patch.as_bytes()), &[0])
            .map(|_| ())
            .map_err(|e| {
                let detail = match &e {
                    Error::GitCommand { stderr, .. } => {
                        stderr.lines().last().unwrap_or_default().to_string()
                    }
                    other => other.to_string(),
                };
                stale(&detail)
            })
    }
}

/// Which of a file's two diffs.
#[derive(Clone, Copy)]
enum Side {
    Unstaged,
    Staged,
}

/// The error for acting on a diff that no longer matches the file.
fn stale(detail: &str) -> Error {
    Error::GitCommand {
        command: "apply".into(),
        stderr: format!(
            "the file changed since its diff was shown; refresh and try again ({detail})"
        ),
    }
}

fn apply_args<'a>(args: &[&'a str], check: bool) -> Vec<&'a str> {
    let mut all = vec!["apply", "--whitespace=nowarn"];
    if check {
        all.push("--check");
    }
    all.extend(args);
    all.push("-");
    all
}

/// The paths a change covers: both sides of a rename.
fn paths(change: &FileChange) -> Vec<&str> {
    let mut paths = vec![change.path.as_str()];
    if let Some(orig) = &change.original_path {
        paths.push(orig);
    }
    paths
}

/// This change's diff out of `git diff` output that may hold several files.
fn pick(out: &[u8], change: &FileChange) -> Option<WorkingDiff> {
    let lossy = String::from_utf8_lossy(out);
    let mut sections: Vec<&str> = Vec::new();
    let mut start = None;
    for (i, _) in lossy.match_indices("diff --git ") {
        if i == 0 || lossy.as_bytes()[i - 1] == b'\n' {
            if let Some(s) = start {
                sections.push(&lossy[s..i]);
            }
            start = Some(i);
        }
    }
    if let Some(s) = start {
        sections.push(&lossy[s..]);
    }
    let parsed: Vec<(usize, FileDiff)> = sections
        .iter()
        .enumerate()
        .filter_map(|(i, s)| diff::parse_git_diff(s).into_iter().next().map(|f| (i, f)))
        .collect();
    let (index, file) = parsed
        .iter()
        .find(|(_, f)| f.path == change.path)
        .or_else(|| parsed.first())
        .cloned()?;
    // Hunks only from byte-exact text: a lossy decode would change the
    // content, and a patch built from it wouldn't apply.
    let exact = std::str::from_utf8(out).is_ok();
    let patch = (exact && !file.binary)
        .then(|| parse_file_patch(sections[index]))
        .flatten();
    Some(WorkingDiff { file, patch })
}
