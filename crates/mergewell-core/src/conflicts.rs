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
    /// It's done, but the uncommitted changes it put aside clash with the
    /// result: those files are conflicted, and the changes are still stashed.
    StashConflicts,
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
        /// That commit's id.
        onto_sha: String,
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

/// What a cherry-pick or revert did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// Committed.
    Done,
    /// It stopped at conflicts: see [`Repository::operation`].
    Conflicts,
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
            let onto_sha = read(&format!("{dir}/onto")).unwrap_or_default();
            let onto = self.name_for(&onto_sha, branch.as_deref());
            let commit = self
                .git(&["log", "-1", "--format=%s", "REBASE_HEAD"])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            return Some(Operation::Rebase {
                branch,
                onto,
                onto_sha,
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
                .or_else(|| {
                    // "Merge branch 'x' into y": just the x.
                    let message = read("MERGE_MSG")?;
                    Some(merged_name(message.lines().next()?).to_string())
                })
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
        self.no_operation("pull")?;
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
        self.join(&args, "@{upstream}", strategy)
    }

    /// Merges `other` (a full ref from [`Repository::branch_ref`]) into the
    /// current branch, or replays the current branch's commits on top of
    /// it. Uncommitted changes are stashed and put back; conflicts stop it
    /// like a pull's.
    pub fn join_branch(&self, other: &str, strategy: PullStrategy) -> Result<PullOutcome> {
        let verb = match strategy {
            PullStrategy::Merge => "merge",
            PullStrategy::Rebase => "rebase",
        };
        self.no_operation(verb)?;
        let message = self.merge_message(other);
        if !other.starts_with("refs/") {
            return Err(Error::GitCommand {
                command: verb.into(),
                stderr: format!("{other:?} isn't a branch"),
            });
        }
        let mut args = vec!["-c", "merge.conflictStyle=diff3"];
        match strategy {
            PullStrategy::Merge => args.extend([
                "merge",
                "--quiet",
                "--autostash",
                "--ff",
                "-m",
                &message,
                other,
            ]),
            // Only this branch, whatever rebase.updateRefs says.
            PullStrategy::Rebase => args.extend([
                "-c",
                "rebase.updateRefs=false",
                "rebase",
                "--quiet",
                "--autostash",
                other,
            ]),
        }
        self.join(&args, other, strategy)
    }

    /// git's usual message for merging `other`, a full ref.
    fn merge_message(&self, other: &str) -> String {
        let what = match other.strip_prefix("refs/remotes/") {
            Some(remote) => format!("remote-tracking branch '{remote}'"),
            None => format!(
                "branch '{}'",
                other.strip_prefix("refs/heads/").unwrap_or(other)
            ),
        };
        match self.current_branch() {
            Some(b) if b != "main" && b != "master" => format!("Merge {what} into {b}"),
            _ => format!("Merge {what}"),
        }
    }

    /// The full ref for a branch as the branch picker names it: local, or
    /// on the primary remote. A tag of the same name can't get in its way.
    pub fn branch_ref(&self, name: &str) -> Option<String> {
        let remote = self.primary_remote().map(|r| r.name);
        let mut candidates = vec![format!("refs/heads/{name}")];
        candidates.extend(remote.map(|r| format!("refs/remotes/{r}/{name}")));
        candidates.into_iter().find(|r| {
            self.git(&["show-ref", "--verify", "--quiet", "--", r])
                .is_ok()
        })
    }

    /// Commits on `from` that aren't on `than` (full refs, ids or HEAD).
    pub fn count_commits(&self, from: &str, than: &str) -> Result<usize> {
        Ok(self
            .git(&["rev-list", "--count", from, &format!("^{than}"), "--"])?
            .trim()
            .parse()
            .unwrap_or(0))
    }

    /// Of the current branch's commits that aren't on `other`, how many are
    /// already on a remote: rebasing would rewrite commits others may have.
    pub fn pushed_since(&self, other: &str) -> Result<usize> {
        let count = |extra: &[&str]| -> Result<usize> {
            let not = format!("^{other}");
            let mut args = vec!["rev-list", "--count", "HEAD", &not];
            args.extend(extra);
            args.push("--");
            Ok(self.git(&args)?.trim().parse().unwrap_or(0))
        };
        Ok(count(&[])?.saturating_sub(count(&["--not", "--remotes"])?))
    }

    /// Applies `sha`'s changes to the current branch as a new commit.
    pub fn cherry_pick(&self, sha: &str) -> Result<ApplyOutcome> {
        self.apply_commit("cherry-pick", sha)
    }

    /// Adds a commit that undoes `sha`.
    pub fn revert(&self, sha: &str) -> Result<ApplyOutcome> {
        self.apply_commit("revert", sha)
    }

    fn apply_commit(&self, verb: &'static str, sha: &str) -> Result<ApplyOutcome> {
        self.no_operation(verb)?;
        if sha.is_empty() || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::GitCommand {
                command: verb.into(),
                stderr: format!("{sha:?} isn't a commit id"),
            });
        }
        let mut args = vec!["-c", "merge.conflictStyle=diff3", verb];
        // A merge's changes are those against its first parent.
        let merge = self
            .git(&["rev-parse", "--verify", "--quiet", &format!("{sha}^2")])
            .is_ok();
        if merge {
            args.extend(["-m", "1"]);
        }
        args.push(sha);
        let Err(e) = self.git_env(&args, &[("GIT_EDITOR", "true")]) else {
            return Ok(ApplyOutcome::Done);
        };
        if self.has_unmerged()? && self.operation().is_some() {
            return Ok(ApplyOutcome::Conflicts);
        }
        // With nothing to commit, a cherry-pick stops and waits (put things
        // back), and a revert just fails, saying nothing on stderr.
        let stopped = self.operation().is_some();
        let nothing = self.git(&["diff", "--cached", "--quiet"]).is_ok();
        if stopped {
            self.abort_operation()?;
        }
        let silent = matches!(&e, Error::GitCommand { stderr, .. } if stderr.is_empty());
        if !nothing || !(stopped || silent) {
            return Err(e);
        }
        if !stopped {
            // The revert's message would turn up in the next commit.
            let _ = std::fs::remove_file(self.git_dir().join("MERGE_MSG"));
        }
        Err(Error::GitCommand {
            command: verb.into(),
            stderr: match verb {
                "revert" => "those changes aren't on this branch any more; there's nothing to undo",
                _ => "this branch already has those changes; there's nothing to do",
            }
            .into(),
        })
    }

    fn no_operation(&self, what: &str) -> Result<()> {
        match self.operation() {
            None => Ok(()),
            Some(op) => Err(Error::GitCommand {
                command: what.into(),
                stderr: format!("finish or abort the {} in progress first", op.verb()),
            }),
        }
    }

    /// A branch name for the commit a rebase is onto: the branch's upstream
    /// if that's it, else any branch there, else its short id.
    fn name_for(&self, sha: &str, branch: Option<&str>) -> String {
        if sha.is_empty() {
            return "another commit".into();
        }
        let names = self
            .git(&[
                "for-each-ref",
                "--points-at",
                sha,
                // Not :short, which turns main into heads/main next to a tag.
                "--format=%(refname)%00%(symref)",
                "refs/heads",
                "refs/remotes",
            ])
            .unwrap_or_default();
        let names: Vec<&str> = names
            .lines()
            .filter_map(|l| l.strip_suffix('\0'))
            .filter_map(|r| {
                r.strip_prefix("refs/heads/")
                    .or_else(|| r.strip_prefix("refs/remotes/"))
            })
            .filter(|n| Some(*n) != branch)
            .collect();
        let upstream = branch.and_then(|b| {
            self.git(&["rev-parse", "--abbrev-ref", &format!("{b}@{{upstream}}")])
                .ok()
        });
        upstream
            .as_deref()
            .map(str::trim)
            .filter(|u| names.contains(u))
            .or(names.first().copied())
            .map_or_else(|| sha.get(..7).unwrap_or(sha).to_string(), str::to_string)
    }

    /// Runs a merge, rebase or pull of `target` and says what it did.
    fn join(&self, args: &[&str], target: &str, strategy: PullStrategy) -> Result<PullOutcome> {
        let before = self.git(&["rev-parse", "HEAD"])?;
        if let Err(e) = self.git_env(args, &[("GIT_EDITOR", "true")]) {
            return if self.operation().is_some() {
                Ok(PullOutcome::Conflicts)
            } else {
                Err(e)
            };
        }
        if self.has_unmerged()? {
            return Ok(PullOutcome::StashConflicts);
        }
        let after = self.git(&["rev-parse", "HEAD"])?;
        if before == after {
            return Ok(PullOutcome::UpToDate);
        }
        // A fast-forward: now exactly the target, which had the old HEAD.
        let upstream = self.git(&["rev-parse", target]).ok();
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
        let regions = is_regular(&self.workdir().join(path))
            .then(|| std::fs::read(self.workdir().join(path)).ok())
            .flatten()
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
        let file = self.workdir().join(path);
        // Writing to a link would change whatever it points at.
        if file.symlink_metadata().is_ok() && !is_regular(&file) {
            return Err(Error::GitCommand {
                command: "resolve".into(),
                stderr: format!("{path} isn't a regular file"),
            });
        }
        std::fs::write(file, text)?;
        self.git(&["add", "--", path])?;
        Ok(())
    }

    /// Stages a file resolved by hand (in an editor). Refuses while it
    /// still has conflict markers.
    pub fn mark_resolved(&self, path: &str) -> Result<()> {
        let file = self.workdir().join(path);
        if is_regular(&file)
            && let Ok(text) = std::fs::read_to_string(&file)
            && parse_conflict_markers(&text).is_some()
        {
            return Err(Error::GitCommand {
                command: "mark resolved".into(),
                stderr: format!("{path} still has conflict markers"),
            });
        }
        if file.symlink_metadata().is_ok() {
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
            (Err(Error::GitCommand { command, stderr }), Some(_)) if stderr.is_empty() => {
                Err(Error::GitCommand {
                    command,
                    stderr: "there's nothing left to commit: skip this commit, or abort".into(),
                })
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

    /// Leaves out the commit a rebase, cherry-pick or revert stopped at (e.g.
    /// it's empty once its conflicts are resolved) and moves on.
    pub fn skip_commit(&self) -> Result<ContinueOutcome> {
        let Some(op) = self.operation() else {
            return Ok(ContinueOutcome::Done);
        };
        if matches!(op, Operation::Merge { .. }) {
            return Err(Error::GitCommand {
                command: "skip".into(),
                stderr: "a merge can't be skipped, only finished or aborted".into(),
            });
        }
        // Which commit it's at, to tell moving on from failing to.
        let at = || {
            ["CHERRY_PICK_HEAD", "REVERT_HEAD", "REBASE_HEAD"]
                .map(|f| std::fs::read(self.git_dir().join(f)).ok())
        };
        let before = (self.operation(), at());
        let result = self.git_env(
            &["-c", "merge.conflictStyle=diff3", op.verb(), "--skip"],
            &[("GIT_EDITOR", "true")],
        );
        match (result, self.operation()) {
            (_, None) => Ok(ContinueOutcome::Done),
            (Ok(_), Some(_)) => Ok(ContinueOutcome::MoreConflicts),
            (Err(_), ref now)
                if (now, &at()) != (&before.0, &before.1) && self.has_unmerged()? =>
            {
                Ok(ContinueOutcome::MoreConflicts)
            }
            (Err(e), Some(_)) => Err(e),
        }
    }

    /// Any files still conflicted.
    pub fn has_unmerged(&self) -> Result<bool> {
        Ok(!self.git(&["ls-files", "-u"])?.trim().is_empty())
    }
}

/// A file, not a link to one (which may be anywhere), a pipe or a device.
pub fn is_regular(path: &std::path::Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

/// The branch in "Merge branch 'x' into y", else the whole line.
fn merged_name(line: &str) -> &str {
    let Some(rest) = [
        "Merge branch '",
        "Merge remote-tracking branch '",
        "Merge tag '",
        "Merge commit '",
    ]
    .iter()
    .find_map(|p| line.strip_prefix(p)) else {
        return line;
    };
    ["' into ", "' of "]
        .iter()
        .find_map(|end| rest.find(end))
        .or_else(|| rest.rfind('\''))
        .map_or(line, |end| &rest[..end])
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
    fn reads_merge_messages() {
        for (line, name) in [
            ("Merge branch 'x'", "x"),
            ("Merge branch 'ann's-fix' into main", "ann's-fix"),
            ("Merge remote-tracking branch 'origin/x' into y", "origin/x"),
            ("Merge branch 'x' of https://e/r", "x"),
            ("Don't lose this", "Don't lose this"),
        ] {
            assert_eq!(merged_name(line), name);
        }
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
