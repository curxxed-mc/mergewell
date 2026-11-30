//! Pulling when both sides have moved, and finishing what that can start:
//! a merge or rebase stopped by conflicts. Detects an operation in progress
//! (also one started outside Mergewell), reads conflicted files, resolves
//! them, and continues or aborts.

use crate::{Error, Repository, Result};

/// How to pull when the local branch and its upstream have both moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullStrategy {
    /// Join them with a merge commit.
    Merge,
    /// Replay the local commits on top of the upstream ones.
    Rebase,
}

/// What a pull did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullOutcome {
    UpToDate,
    FastForwarded {
        commits: usize,
    },
    /// Both sides had moved; merged cleanly.
    Merged,
    /// Both sides had moved; the local commits were replayed cleanly.
    Rebased,
    /// It stopped at conflicts: see [`Repository::operation`].
    Conflicts,
}

/// A merge, rebase, cherry-pick or revert waiting to be finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    Merge {
        /// What's being merged in, e.g. "origin/main" or a merge message.
        incoming: String,
    },
    Rebase {
        /// The branch being rebased, if on one.
        branch: Option<String>,
        /// What it's being replayed onto, e.g. "origin/main".
        onto: String,
        /// Which commit it's at (1-based) and how many there are.
        step: usize,
        total: usize,
        /// The commit being replayed's subject.
        commit: Option<String>,
    },
    CherryPick,
    Revert,
}

impl Operation {
    /// The command it continues and aborts with (`git <verb> --abort`).
    fn verb(&self) -> &'static str {
        match self {
            Operation::Merge { .. } => "merge",
            Operation::Rebase { .. } => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        }
    }

    /// In a rebase git's "ours" is the code being rebased onto and
    /// "theirs" is your commit; everywhere else it's the other way round.
    pub fn yours_is_theirs(&self) -> bool {
        matches!(self, Operation::Rebase { .. })
    }
}

/// Which versions of a conflicted file exist (index stages 1–3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConflictSides {
    /// The common ancestor (stage 1).
    pub base: bool,
    /// Git's "ours" (stage 2).
    pub ours: bool,
    /// Git's "theirs" (stage 3).
    pub theirs: bool,
}

/// git's side of a conflict. The UI maps it to "yours" / "incoming" with
/// [`Operation::yours_is_theirs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

/// A stretch of a conflicted text file: as is, or a conflict between two
/// (or, with diff3 markers, three) versions. Texts are verbatim, line
/// endings included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Region {
    Common(String),
    Conflict {
        ours: String,
        /// The common ancestor's text, when the markers include it.
        base: Option<String>,
        theirs: String,
        /// The labels after the markers, e.g. "HEAD" and "a2a1642 (mine)".
        ours_label: String,
        theirs_label: String,
    },
}

/// How to resolve one conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Ours,
    Theirs,
    OursThenTheirs,
    TheirsThenOurs,
}

/// A conflicted file, ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictFile {
    pub path: String,
    pub sides: ConflictSides,
    /// The file's conflict markers split up, if it's UTF-8 text that has
    /// them. `None` for binary files, or when one side deleted the file.
    pub regions: Option<Vec<Region>>,
}

impl ConflictFile {
    /// One side deleted the file and the other changed it: resolved by
    /// keeping or deleting it, not by picking lines.
    pub fn delete_vs_modify(&self) -> bool {
        self.sides.ours != self.sides.theirs
    }

    pub fn conflict_count(&self) -> usize {
        self.regions.as_ref().map_or(0, |r| {
            r.iter()
                .filter(|r| matches!(r, Region::Conflict { .. }))
                .count()
        })
    }
}

/// Splits text with conflict markers into regions. `None` if it has no
/// complete conflict (no markers, or a half-written one).
pub fn parse_conflict_markers(text: &str) -> Option<Vec<Region>> {
    enum In {
        Common,
        Ours,
        Base,
        Theirs,
    }
    let marker = |line: &str, m: &str| {
        line.strip_prefix(m)
            .filter(|rest| rest.is_empty() || rest.starts_with([' ', '\r', '\n']))
            .map(|rest| rest.trim().to_string())
    };
    let mut regions = Vec::new();
    let mut state = In::Common;
    let (mut common, mut ours, mut base, mut theirs) =
        (String::new(), String::new(), None::<String>, String::new());
    let mut ours_label = String::new();
    for line in text.split_inclusive('\n') {
        match state {
            In::Common => {
                if let Some(label) = marker(line, "<<<<<<<") {
                    if !common.is_empty() {
                        regions.push(Region::Common(std::mem::take(&mut common)));
                    }
                    ours_label = label;
                    state = In::Ours;
                } else {
                    common.push_str(line);
                }
            }
            In::Ours | In::Base => {
                if marker(line, "|||||||").is_some() {
                    base = Some(String::new());
                    state = In::Base;
                } else if marker(line, "=======").is_some() {
                    state = In::Theirs;
                } else if let (In::Base, Some(b)) = (&state, base.as_mut()) {
                    b.push_str(line);
                } else {
                    ours.push_str(line);
                }
            }
            In::Theirs => {
                if let Some(label) = marker(line, ">>>>>>>") {
                    regions.push(Region::Conflict {
                        ours: std::mem::take(&mut ours),
                        base: base.take(),
                        theirs: std::mem::take(&mut theirs),
                        ours_label: std::mem::take(&mut ours_label),
                        theirs_label: label,
                    });
                    state = In::Common;
                } else {
                    theirs.push_str(line);
                }
            }
        }
    }
    if !matches!(state, In::Common) {
        return None; // a conflict that never closed
    }
    if !common.is_empty() {
        regions.push(Region::Common(common));
    }
    regions
        .iter()
        .any(|r| matches!(r, Region::Conflict { .. }))
        .then_some(regions)
}

/// The file with each conflict resolved by its pick (in order). `None` if
/// a conflict has no pick.
pub fn resolve_regions(regions: &[Region], picks: &[Option<Pick>]) -> Option<String> {
    let mut out = String::new();
    let mut picks = picks.iter();
    for region in regions {
        match region {
            Region::Common(text) => out.push_str(text),
            Region::Conflict { ours, theirs, .. } => {
                let joined = |a: &str, b: &str| {
                    // Keep both on their own lines even if the first lacks
                    // a final newline.
                    let mut s = a.to_string();
                    if !s.is_empty() && !s.ends_with('\n') && !b.is_empty() {
                        s.push('\n');
                    }
                    s + b
                };
                out.push_str(&match (*picks.next()?)? {
                    Pick::Ours => ours.clone(),
                    Pick::Theirs => theirs.clone(),
                    Pick::OursThenTheirs => joined(ours, theirs),
                    Pick::TheirsThenOurs => joined(theirs, ours),
                });
            }
        }
    }
    Some(out)
}

/// What continuing did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinueOutcome {
    /// The operation is finished.
    Done,
    /// A rebase moved on and stopped at the next commit's conflicts.
    MoreConflicts,
}

impl Repository {
    /// The merge, rebase, cherry-pick or revert in progress, if any.
    pub fn operation(&self) -> Option<Operation> {
        let git_dir = self.git_dir();
        let read = |name: &str| {
            std::fs::read_to_string(git_dir.join(name))
                .ok()
                .map(|s| s.trim().to_string())
        };
        for dir in ["rebase-merge", "rebase-apply"] {
            if !git_dir.join(dir).is_dir() {
                continue;
            }
            let (step, total) = if dir == "rebase-merge" {
                (read("rebase-merge/msgnum"), read("rebase-merge/end"))
            } else {
                (read("rebase-apply/next"), read("rebase-apply/last"))
            };
            let branch = read(&format!("{dir}/head-name"))
                .and_then(|h| h.strip_prefix("refs/heads/").map(str::to_string));
            let onto = branch
                .as_deref()
                .and_then(|b| {
                    self.git(&["rev-parse", "--abbrev-ref", &format!("{b}@{{upstream}}")])
                        .ok()
                })
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let sha = read(&format!("{dir}/onto"))?;
                    Some(sha.get(..7).unwrap_or(&sha).to_string())
                })
                .unwrap_or_else(|| "another commit".into());
            let commit = self
                .git(&["log", "-1", "--format=%s", "REBASE_HEAD"])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            return Some(Operation::Rebase {
                branch,
                onto,
                step: step.and_then(|s| s.parse().ok()).unwrap_or(1),
                total: total.and_then(|s| s.parse().ok()).unwrap_or(1),
                commit,
            });
        }
        if git_dir.join("MERGE_HEAD").exists() {
            let incoming = self
                .git(&["rev-parse", "--abbrev-ref", "@{upstream}"])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|u| {
                    // Only call it the upstream if that's what's merging.
                    !u.is_empty()
                        && self.git(&["rev-parse", "MERGE_HEAD"]).ok()
                            == self.git(&["rev-parse", u]).ok()
                })
                .or_else(|| read("MERGE_MSG").and_then(|m| m.lines().next().map(str::to_string)))
                .unwrap_or_else(|| "another branch".into());
            return Some(Operation::Merge { incoming });
        }
        if git_dir.join("CHERRY_PICK_HEAD").exists() {
            return Some(Operation::CherryPick);
        }
        if git_dir.join("REVERT_HEAD").exists() {
            return Some(Operation::Revert);
        }
        None
    }

    /// `pull.rebase` from the user's git config, if set.
    pub fn pull_preference(&self) -> Option<PullStrategy> {
        let value = self.git(&["config", "--get", "pull.rebase"]).ok()?;
        match value.trim() {
            "false" => Some(PullStrategy::Merge),
            "" => None,
            _ => Some(PullStrategy::Rebase), // true, merges, interactive
        }
    }

    /// Pulls with a merge or a rebase, for when both sides have moved.
    /// Uncommitted changes are stashed and put back (`--autostash`). Stops
    /// with [`PullOutcome::Conflicts`] if they clash; conflict markers show
    /// the common ancestor too (diff3).
    pub fn pull_with(&self, strategy: PullStrategy) -> Result<PullOutcome> {
        let before = self.git(&["rev-parse", "HEAD"])?;
        let how = match strategy {
            PullStrategy::Merge => ["--no-rebase", "--ff", "--no-edit"].as_slice(),
            PullStrategy::Rebase => ["--rebase"].as_slice(),
        };
        let mut args = vec![
            "-c",
            "merge.conflictStyle=diff3",
            "pull",
            "--quiet",
            "--autostash",
        ];
        args.extend(how);
        if let Err(e) = self.git_env(&args, &[("GIT_EDITOR", "true")]) {
            return if self.operation().is_some() {
                Ok(PullOutcome::Conflicts)
            } else {
                Err(e)
            };
        }
        let after = self.git(&["rev-parse", "HEAD"])?;
        if before == after {
            return Ok(PullOutcome::UpToDate);
        }
        // A fast-forward: now exactly the upstream, which had the old HEAD.
        let upstream = self.git(&["rev-parse", "@{upstream}"]).ok();
        let fast_forward = upstream.as_deref() == Some(after.as_str())
            && self
                .git(&["merge-base", "--is-ancestor", before.trim(), "HEAD"])
                .is_ok();
        Ok(if fast_forward {
            let commits = self
                .git(&["rev-list", "--count", &format!("{}..HEAD", before.trim())])?
                .trim()
                .parse()
                .unwrap_or(0);
            PullOutcome::FastForwarded { commits }
        } else {
            match strategy {
                PullStrategy::Merge => PullOutcome::Merged,
                PullStrategy::Rebase => PullOutcome::Rebased,
            }
        })
    }

    /// Which versions of `path` exist while it's conflicted.
    pub fn conflict_sides(&self, path: &str) -> Result<ConflictSides> {
        let out = self.git(&["ls-files", "-u", "-z", "--", path])?;
        let mut sides = ConflictSides::default();
        for entry in out.split('\0').filter(|e| !e.is_empty()) {
            // "<mode> <sha> <stage>\t<path>"
            match entry.split('\t').next().and_then(|m| m.rsplit(' ').next()) {
                Some("1") => sides.base = true,
                Some("2") => sides.ours = true,
                Some("3") => sides.theirs = true,
                _ => {}
            }
        }
        Ok(sides)
    }

    /// A conflicted file: which sides exist, and its conflicts if it's text.
    pub fn conflict_file(&self, path: &str) -> Result<ConflictFile> {
        let sides = self.conflict_sides(path)?;
        let regions = std::fs::read(self.workdir().join(path))
            .ok()
            .filter(|b| !b.contains(&0))
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|text| parse_conflict_markers(&text));
        Ok(ConflictFile {
            path: path.to_string(),
            sides,
            regions,
        })
    }

    /// Resolves a whole file by taking git's `side`: that version of it, or
    /// deleting it if that side deleted it. Stages the result.
    pub fn resolve_with(&self, path: &str, side: Side) -> Result<()> {
        let sides = self.conflict_sides(path)?;
        let (exists, flag) = match side {
            Side::Ours => (sides.ours, "--ours"),
            Side::Theirs => (sides.theirs, "--theirs"),
        };
        if exists {
            self.git(&["checkout", flag, "--", path])?;
            self.git(&["add", "--", path])?;
        } else {
            self.git(&["rm", "--quiet", "--", path])?;
        }
        Ok(())
    }

    /// Writes `text` as the resolved file and stages it.
    pub fn write_resolution(&self, path: &str, text: &str) -> Result<()> {
        std::fs::write(self.workdir().join(path), text)?;
        self.git(&["add", "--", path])?;
        Ok(())
    }

    /// Stages a file resolved by hand (in an editor). Refuses while it
    /// still has conflict markers.
    pub fn mark_resolved(&self, path: &str) -> Result<()> {
        let file = self.workdir().join(path);
        if let Ok(text) = std::fs::read_to_string(&file)
            && parse_conflict_markers(&text).is_some()
        {
            return Err(Error::GitCommand {
                command: "mark resolved".into(),
                stderr: format!("{path} still has conflict markers"),
            });
        }
        if file.exists() {
            self.git(&["add", "--", path])?;
        } else {
            self.git(&["rm", "--quiet", "--cached", "--", path])?;
        }
        Ok(())
    }

    /// Finishes the operation in progress once every conflict is resolved.
    /// A rebase may stop again at the next commit's conflicts.
    pub fn continue_operation(&self) -> Result<ContinueOutcome> {
        let Some(op) = self.operation() else {
            return Ok(ContinueOutcome::Done);
        };
        let verb = op.verb();
        // diff3 again, so a rebase's later stops show the common ancestor.
        let result = self.git_env(
            &["-c", "merge.conflictStyle=diff3", verb, "--continue"],
            &[("GIT_EDITOR", "true")],
        );
        match (result, self.operation()) {
            (_, None) => Ok(ContinueOutcome::Done),
            (Ok(_), Some(_)) => Ok(ContinueOutcome::MoreConflicts),
            (Err(_), Some(Operation::Rebase { .. })) if self.has_unmerged()? => {
                Ok(ContinueOutcome::MoreConflicts)
            }
            (Err(e), Some(_)) => Err(e),
        }
    }

    /// Gives up on the operation in progress, back to how things were.
    pub fn abort_operation(&self) -> Result<()> {
        if let Some(op) = self.operation() {
            self.git(&[op.verb(), "--abort"])?;
        }
        Ok(())
    }

    /// Leaves out the commit a rebase stopped at (e.g. it's empty once its
    /// conflicts are resolved) and moves on.
    pub fn skip_rebase_commit(&self) -> Result<ContinueOutcome> {
        let result = self.git_env(
            &["-c", "merge.conflictStyle=diff3", "rebase", "--skip"],
            &[("GIT_EDITOR", "true")],
        );
        match (result, self.operation()) {
            (_, None) => Ok(ContinueOutcome::Done),
            (Ok(_), Some(_)) => Ok(ContinueOutcome::MoreConflicts),
            (Err(_), Some(_)) if self.has_unmerged()? => Ok(ContinueOutcome::MoreConflicts),
            (Err(e), Some(_)) => Err(e),
        }
    }

    /// Any files still conflicted.
    pub fn has_unmerged(&self) -> Result<bool> {
        Ok(!self.git(&["ls-files", "-u"])?.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF3: &str =
        "a\n<<<<<<< HEAD\nMINE\n||||||| 9abcae5\nb\n=======\nTHEIRS\n>>>>>>> 49168f9\nc\n";

    #[test]
    fn parses_diff3_and_plain_markers() {
        let regions = parse_conflict_markers(DIFF3).unwrap();
        assert_eq!(
            regions,
            [
                Region::Common("a\n".into()),
                Region::Conflict {
                    ours: "MINE\n".into(),
                    base: Some("b\n".into()),
                    theirs: "THEIRS\n".into(),
                    ours_label: "HEAD".into(),
                    theirs_label: "49168f9".into(),
                },
                Region::Common("c\n".into()),
            ]
        );
        let plain = "<<<<<<< ours\nx\n=======\ny\n>>>>>>> theirs\n";
        assert!(matches!(
            &parse_conflict_markers(plain).unwrap()[0],
            Region::Conflict { base: None, .. }
        ));
        assert!(parse_conflict_markers("no conflicts\n").is_none());
        assert!(parse_conflict_markers("<<<<<<< a\nhalf\n=======\n").is_none());
        // Look-alikes inside a line aren't markers.
        assert!(parse_conflict_markers("x <<<<<<< y\n=======\n").is_none());
    }

    #[test]
    fn crlf_survives() {
        let text = "a\r\n<<<<<<< HEAD\r\nm\r\n=======\r\nt\r\n>>>>>>> x\r\nc\r\n";
        let regions = parse_conflict_markers(text).unwrap();
        assert_eq!(
            resolve_regions(&regions, &[Some(Pick::Theirs)]).unwrap(),
            "a\r\nt\r\nc\r\n"
        );
    }

    #[test]
    fn resolves_each_pick() {
        let regions = parse_conflict_markers(DIFF3).unwrap();
        let with = |p| resolve_regions(&regions, &[Some(p)]).unwrap();
        assert_eq!(with(Pick::Ours), "a\nMINE\nc\n");
        assert_eq!(with(Pick::Theirs), "a\nTHEIRS\nc\n");
        assert_eq!(with(Pick::OursThenTheirs), "a\nMINE\nTHEIRS\nc\n");
        assert_eq!(with(Pick::TheirsThenOurs), "a\nTHEIRS\nMINE\nc\n");
        assert_eq!(resolve_regions(&regions, &[None]), None);
        // A side without a final newline still gets its own line.
        let eof = parse_conflict_markers("<<<<<<< a\nx=======\ny\n>>>>>>> b\n");
        // "x=======" isn't a marker, so that one never closes.
        assert!(eof.is_none());
    }
}
