//! Branches and stashes: list, switch, create, rename, delete; stash
//! uncommitted work per branch and bring it back later.

use crate::{Error, FileChange, FileDiff, Repository, Result, change_paths, diff};

/// Prefix of stash messages Mergewell creates, followed by the branch name.
const STASH_PREFIX: &str = "mergewell: ";
/// Marks the stash a discard saved as its backup.
pub const DISCARD_PREFIX: &str = "mergewell discarded: ";

/// How the files look once a discard is done, for its backup.
pub(crate) enum DiscardAfter<'a> {
    /// Back to the last commit (a whole-file discard).
    Head,
    /// With this patch reverse-applied (a hunk or line discard).
    Reversed(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    pub name: String,
    /// e.g. `origin/main`.
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// The upstream was deleted on the remote.
    pub upstream_gone: bool,
    pub is_current: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Branches {
    /// Local branches, current first, then by name.
    pub local: Vec<BranchInfo>,
    /// Branches on the primary remote with no local branch of that name.
    pub remote_only: Vec<String>,
    /// The remote's default branch (from `origin/HEAD`), else `main`/`master`.
    pub default: Option<String>,
}

impl Branches {
    pub fn current(&self) -> Option<&BranchInfo> {
        self.local.iter().find(|b| b.is_current)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.local.iter().any(|b| b.name == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchMode {
    /// Carry uncommitted changes to the new branch (git's default).
    BringChanges,
    /// Stash them on the current branch first, to restore later.
    StashChanges,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    /// Position in `git stash list` (`stash@{index}`). Changes as stashes
    /// are added and removed, so re-read the list before using it.
    pub index: usize,
    /// Branch the changes were stashed from.
    pub branch: Option<String>,
    pub message: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// A backup of changes thrown away with [`Repository::discard`], not
    /// changes put aside to come back to.
    pub discarded: bool,
}

impl Repository {
    pub fn branches(&self) -> Result<Branches> {
        let out = self.git(&[
            "for-each-ref",
            "refs/heads",
            "--format=%(refname:short)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(HEAD)",
        ])?;
        let mut local: Vec<BranchInfo> = out
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\0');
                let name = f.next().filter(|n| !n.is_empty())?.to_string();
                let upstream = f.next().filter(|u| !u.is_empty()).map(str::to_string);
                let track = f.next().unwrap_or_default();
                let is_current = f.next() == Some("*");
                let (ahead, behind) = parse_track(track);
                Some(BranchInfo {
                    name,
                    upstream_gone: track == "gone",
                    upstream,
                    ahead,
                    behind,
                    is_current,
                })
            })
            .collect();
        local.sort_by(|a, b| {
            b.is_current
                .cmp(&a.is_current)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        let remote = self.primary_remote().map(|r| r.name);
        let mut remote_only = Vec::new();
        if let Some(remote) = &remote {
            let out = self.git(&[
                "for-each-ref",
                &format!("refs/remotes/{remote}"),
                "--format=%(refname:short)%00%(symref)",
            ])?;
            let prefix = format!("{remote}/");
            for line in out.lines() {
                let mut f = line.split('\0');
                let (Some(name), symref) = (f.next(), f.next().unwrap_or_default()) else {
                    continue;
                };
                // Skip `origin/HEAD` (a symbolic ref).
                if !symref.is_empty() {
                    continue;
                }
                if let Some(short) = name.strip_prefix(&prefix)
                    && short != "HEAD"
                    && !local.iter().any(|b| b.name == short)
                {
                    remote_only.push(short.to_string());
                }
            }
        }
        remote_only.sort_by_key(|n| n.to_lowercase());

        let default = remote
            .as_deref()
            .and_then(|r| {
                self.git(&["symbolic-ref", "--short", &format!("refs/remotes/{r}/HEAD")])
                    .ok()
                    .and_then(|s| s.trim().strip_prefix(&format!("{r}/")).map(str::to_string))
            })
            .or_else(|| {
                ["main", "master"]
                    .into_iter()
                    .find(|n| local.iter().any(|b| b.name == *n))
                    .map(str::to_string)
            });

        Ok(Branches {
            local,
            remote_only,
            default,
        })
    }

    /// Checks a new branch name: valid for Git and not already taken.
    pub fn validate_new_branch_name(&self, name: &str) -> std::result::Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a branch name.".into());
        }
        if self.git(&["check-ref-format", "--branch", name]).is_err() || name.starts_with('-') {
            return Err(format!(
                "\"{name}\" isn't a valid branch name (no spaces, \"..\", \"~\", \"^\", \":\" or a trailing \".lock\")."
            ));
        }
        if self
            .git(&[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}"),
            ])
            .is_ok()
        {
            return Err(format!("A branch called \"{name}\" already exists."));
        }
        Ok(())
    }

    /// Switches to `name`. A branch that only exists on the remote gets a
    /// local branch tracking it.
    ///
    /// With [`SwitchMode::StashChanges`], uncommitted changes (including new
    /// files) are stashed on the current branch first; if the switch then
    /// fails they're restored, so nothing is lost.
    pub fn switch_branch(&self, name: &str, mode: SwitchMode) -> Result<()> {
        // A remote can have branches named like options ("--orphan=x").
        if name.starts_with('-') {
            return Err(Error::GitCommand {
                command: "switch".into(),
                stderr: format!("{name:?} looks like an option, not a branch"),
            });
        }
        let stashed = match mode {
            SwitchMode::StashChanges if !self.status()?.is_empty() => {
                let from = self.current_branch().unwrap_or_else(|| "HEAD".into());
                self.stash_changes_for(&from)?;
                true
            }
            _ => false,
        };
        if let Err(e) = self.git(&["switch", "--quiet", name]) {
            if stashed {
                let _ = self.git(&["stash", "pop", "--quiet"]);
            }
            return Err(e);
        }
        Ok(())
    }

    /// Fetches a pull request's ref (e.g. `refs/pull/12/head`) from the
    /// primary remote into `local_branch` and switches to it. If you're
    /// already on that branch it's fast-forwarded to the PR's latest commit.
    pub fn checkout_pull_request(
        &self,
        pr_ref: &str,
        local_branch: &str,
        mode: SwitchMode,
    ) -> Result<()> {
        let remote = self.primary_remote().ok_or_else(|| Error::GitCommand {
            command: "fetch".into(),
            stderr: "this repository has no remote".into(),
        })?;
        if self.current_branch().as_deref() == Some(local_branch) {
            self.git(&["fetch", "--quiet", &remote.name, pr_ref])?;
            self.git(&["merge", "--ff-only", "--quiet", "FETCH_HEAD"])?;
            return Ok(());
        }
        // `+` lets a re-fetch move the branch when the PR was force-pushed.
        self.git(&[
            "fetch",
            "--quiet",
            &remote.name,
            &format!("+{pr_ref}:refs/heads/{local_branch}"),
        ])?;
        self.switch_branch(local_branch, mode)
    }

    /// Creates `name` from the current commit and switches to it.
    /// Uncommitted changes come along.
    pub fn create_branch(&self, name: &str) -> Result<()> {
        if let Err(msg) = self.validate_new_branch_name(name) {
            return Err(Error::GitCommand {
                command: "switch -c".into(),
                stderr: msg,
            });
        }
        self.git(&["switch", "--quiet", "-c", name.trim()])?;
        Ok(())
    }

    /// Renames the current branch.
    pub fn rename_current_branch(&self, new_name: &str) -> Result<()> {
        if let Err(msg) = self.validate_new_branch_name(new_name) {
            return Err(Error::GitCommand {
                command: "branch -m".into(),
                stderr: msg,
            });
        }
        self.git(&["branch", "-m", new_name.trim()])?;
        Ok(())
    }

    /// Commits on `name` that are neither on `into` nor pushed to its
    /// upstream; deleting the branch would lose these.
    pub fn unmerged_commits(&self, name: &str, into: &str) -> Result<usize> {
        let (name, into) = (format!("refs/heads/{name}"), format!("refs/heads/{into}"));
        let upstream = self.git(&["for-each-ref", "--format=%(upstream)", &name])?;
        let upstream = upstream.trim();
        let mut args = vec!["rev-list", "--count", &name, "--not", &into];
        let exists = !upstream.is_empty()
            && self
                .git(&["show-ref", "--verify", "--quiet", "--", upstream])
                .is_ok();
        if exists {
            args.push(upstream);
        }
        args.push("--");
        Ok(self.git(&args)?.trim().parse().unwrap_or(0))
    }

    /// Commits on `name` that aren't on `into`, ignoring its upstream. This
    /// is what would be lost if the branch were deleted on the remote too.
    pub fn commits_not_on(&self, name: &str, into: &str) -> Result<usize> {
        Ok(self
            .git(&[
                "rev-list",
                "--count",
                &format!("refs/heads/{name}"),
                "--not",
                &format!("refs/heads/{into}"),
                "--",
            ])?
            .trim()
            .parse()
            .unwrap_or(0))
    }

    /// The remote and branch name `name` tracks, e.g. ("origin", "feature").
    pub fn upstream_of(&self, name: &str) -> Option<(String, String)> {
        let remote = self
            .git(&["config", "--get", &format!("branch.{name}.remote")])
            .ok()?
            .trim()
            .to_string();
        let merge = self
            .git(&["config", "--get", &format!("branch.{name}.merge")])
            .ok()?;
        let branch = merge.trim().strip_prefix("refs/heads/")?.to_string();
        (!remote.is_empty() && remote != ".").then_some((remote, branch))
    }

    /// Deletes the branch `name` tracks on its remote. Call before deleting
    /// the local branch, which forgets the tracking info.
    pub fn delete_remote_branch(&self, name: &str) -> Result<()> {
        let (remote, branch) = self.upstream_of(name).ok_or_else(|| Error::GitCommand {
            command: "push --delete".into(),
            stderr: format!("{name} doesn't track a branch on a remote"),
        })?;
        self.git(&[
            "push",
            "--quiet",
            "--delete",
            "--",
            &remote,
            &format!("refs/heads/{branch}"),
        ])?;
        Ok(())
    }

    /// Deletes a local branch, even if it has unmerged commits; callers
    /// should check [`Self::unmerged_commits`] and confirm first. Refuses to
    /// delete the current branch.
    pub fn delete_branch(&self, name: &str) -> Result<()> {
        if self.current_branch().as_deref() == Some(name) {
            return Err(Error::GitCommand {
                command: "branch -D".into(),
                stderr: "can't delete the branch you're on; switch to another branch first".into(),
            });
        }
        self.git(&["branch", "-D", "--", name])?;
        Ok(())
    }

    /// Stashes all uncommitted changes, including new files, labelled with
    /// the current branch so they can be offered back there.
    pub fn stash_changes(&self) -> Result<()> {
        let branch = self.current_branch().unwrap_or_else(|| "HEAD".into());
        self.stash_changes_for(&branch)
    }

    fn stash_changes_for(&self, branch: &str) -> Result<()> {
        self.git(&[
            "stash",
            "push",
            "--quiet",
            "--include-untracked",
            "-m",
            &format!("{STASH_PREFIX}{branch}"),
        ])?;
        Ok(())
    }

    pub fn stashes(&self) -> Result<Vec<StashEntry>> {
        let out = self.git(&[
            "stash",
            "list",
            // %cs, not --date=short: that would turn stash@{0} into a date.
            "--format=%gd%x00%gs%x00%cs",
        ])?;
        Ok(parse_stash_list(&out))
    }

    /// Applies a stash and removes it. If it conflicts with the working
    /// tree, Git keeps the stash and the error says so.
    pub fn restore_stash(&self, index: usize) -> Result<()> {
        // A discard backup goes back the careful way: it may hold one hunk
        // of a file that still has other changes, which `stash pop` refuses.
        if self
            .stashes()?
            .iter()
            .any(|s| s.index == index && s.discarded)
        {
            return self.restore_discard(index);
        }
        self.git(&["stash", "pop", "--quiet", &format!("stash@{{{index}}}")])?;
        Ok(())
    }

    /// The changes in a stash, new files included.
    pub fn stash_diff(&self, index: usize) -> Result<Vec<FileDiff>> {
        let out = self.git(&[
            "-c",
            "core.quotePath=false",
            "stash",
            "show",
            "--patch",
            "--include-untracked",
            "--find-renames",
            "--no-color",
            "--no-ext-diff",
            &format!("stash@{{{index}}}"),
        ])?;
        Ok(diff::parse_git_diff(&out))
    }

    /// Throws away changes to these files (edits, staged changes, new
    /// files). First saves them as a stash marked as a discard backup, so
    /// [`Repository::undo_discard`] or the stash list can bring them back.
    ///
    /// The backup holds only these files: `git stash push -- <paths>` would
    /// also record everything else that's staged, and restoring it would
    /// then clash with those unrelated files.
    pub fn discard(&self, changes: &[&FileChange]) -> Result<()> {
        let paths = change_paths(changes);
        if paths.is_empty() {
            return Ok(());
        }
        let names: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
        let label = match names.len() {
            1..=3 => names.join(", "),
            n => format!("{} and {} more", names[..2].join(", "), n - 2),
        };
        self.save_discard_backup(&paths, &label, DiscardAfter::Head)?;

        // 2. Only now throw the changes away: files HEAD has go back to it,
        //    the rest (new files) leave the index and the disk.
        let mut ls = vec!["ls-tree", "-r", "-z", "--name-only", "HEAD", "--"];
        ls.extend(paths.iter().map(String::as_str));
        let in_head: Vec<String> = self
            .git(&ls)?
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
        if !in_head.is_empty() {
            let mut restore = vec!["restore", "--source=HEAD", "--staged", "--worktree", "--"];
            restore.extend(in_head.iter().map(String::as_str));
            self.git(&restore)?;
        }
        let new: Vec<&String> = paths.iter().filter(|p| !in_head.contains(p)).collect();
        if !new.is_empty() {
            let mut rm = vec!["rm", "--cached", "-q", "-f", "--ignore-unmatch", "--"];
            rm.extend(new.iter().map(|p| p.as_str()));
            self.git(&rm)?;
            for path in new {
                let file = self.workdir().join(path);
                if file.is_file() || file.is_symlink() {
                    std::fs::remove_file(&file)?;
                }
            }
        }
        Ok(())
    }

    /// Saves `paths` as a stash marked as a discard backup (`label` says
    /// what was dropped), before anything is thrown away.
    ///
    /// The stash holds only these files, in the shape `git stash` uses:
    /// its working-tree commit has the files as they are on disk now, and
    /// its index commit has them as the discard will leave them (`after`).
    /// [`Repository::restore_discard`] uses the latter to check nothing was
    /// edited since before it puts the backup back. Both are built in a
    /// throwaway index, so the real index and working tree aren't touched.
    pub(crate) fn save_discard_backup(
        &self,
        paths: &[String],
        label: &str,
        after: DiscardAfter<'_>,
    ) -> Result<()> {
        let message = format!("{DISCARD_PREFIX}{label}");
        let index = self.git_dir().join("mergewell-discard-index");
        let head = self.git(&["rev-parse", "HEAD"])?;
        let head = head.trim();
        let head_tree = format!("{head}^{{tree}}");
        let trees = (|| -> Result<(String, String)> {
            self.git_with_index(&index, &["read-tree", "HEAD"])?;
            let mut add = vec!["add", "-A", "--"];
            add.extend(paths.iter().map(String::as_str));
            self.git_with_index(&index, &add)?;
            let before = self.git_with_index(&index, &["write-tree"])?;
            let after = match after {
                DiscardAfter::Head => self.git(&["rev-parse", &head_tree])?,
                DiscardAfter::Reversed(patch) => {
                    self.git_with_index_stdin(
                        &index,
                        &["apply", "--cached", "--reverse", "--whitespace=nowarn", "-"],
                        patch.as_bytes(),
                    )?;
                    self.git_with_index(&index, &["write-tree"])?
                }
            };
            Ok((before.trim().to_string(), after.trim().to_string()))
        })();
        let _ = std::fs::remove_file(&index);
        let (before, after) = trees?;
        let after_commit = self.git(&["commit-tree", &after, "-p", head, "-m", "after discard"])?;
        let backup = self.git(&[
            "commit-tree",
            &before,
            "-p",
            head,
            "-p",
            after_commit.trim(),
            "-m",
            &message,
        ])?;
        self.git(&["stash", "store", "-m", &message, backup.trim()])?;
        Ok(())
    }

    /// Brings back the most recently discarded changes. Fails if there are
    /// none, or if a discarded file was edited since (the backup is kept).
    pub fn undo_discard(&self) -> Result<()> {
        let latest = self
            .stashes()?
            .into_iter()
            .find(|s| s.discarded)
            .ok_or_else(|| Error::GitCommand {
                command: "undo discard".into(),
                stderr: "there are no discarded changes to bring back".into(),
            })?;
        self.restore_discard(latest.index)
    }

    /// Puts a discard backup back exactly as it was saved, then drops it.
    ///
    /// Unlike restoring an ordinary stash, this works when the file still
    /// has other changes (a discarded hunk): each file is checked to still
    /// be just as the discard left it, then overwritten with the backup.
    /// A file edited since is never overwritten; the backup stays.
    pub fn restore_discard(&self, index: usize) -> Result<()> {
        let backup = format!("stash@{{{index}}}");
        let after = format!("{backup}^2");
        let names = self.git(&["diff", "--name-only", "-z", "--no-renames", &after, &backup])?;
        let paths: Vec<&str> = names.split('\0').filter(|p| !p.is_empty()).collect();
        for path in &paths {
            let on_disk = self
                .workdir()
                .join(path)
                .exists()
                .then(|| self.git(&["hash-object", "--", path]))
                .transpose()?
                .map(|id| id.trim().to_string());
            let expected = self
                .git(&[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{after}:{path}"),
                ])
                .ok()
                .map(|id| id.trim().to_string());
            if on_disk != expected {
                return Err(Error::GitCommand {
                    command: "undo discard".into(),
                    stderr: format!(
                        "{path} was edited after the discard, so it wasn't overwritten; \
                         the backup is still under Stashes"
                    ),
                });
            }
        }
        let (kept, gone): (Vec<&str>, Vec<&str>) = paths.iter().partition(|path| {
            self.git(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{backup}:{path}"),
            ])
            .is_ok()
        });
        if !kept.is_empty() {
            let source = format!("--source={backup}");
            let mut restore = vec!["restore", source.as_str(), "--worktree", "--"];
            restore.extend(kept);
            self.git(&restore)?;
        }
        for path in gone {
            let _ = std::fs::remove_file(self.workdir().join(path));
        }
        self.drop_stash(index)
    }

    pub fn drop_stash(&self, index: usize) -> Result<()> {
        self.git(&["stash", "drop", "--quiet", &format!("stash@{{{index}}}")])?;
        Ok(())
    }
}

/// `ahead 2, behind 1` → (2, 1).
fn parse_track(track: &str) -> (usize, usize) {
    let (mut ahead, mut behind) = (0, 0);
    for part in track.split(',') {
        let mut words = part.split_whitespace();
        match (words.next(), words.next().and_then(|n| n.parse().ok())) {
            (Some("ahead"), Some(n)) => ahead = n,
            (Some("behind"), Some(n)) => behind = n,
            _ => {}
        }
    }
    (ahead, behind)
}

fn parse_stash_list(out: &str) -> Vec<StashEntry> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.split('\0');
            let index = f
                .next()?
                .strip_prefix("stash@{")?
                .strip_suffix('}')?
                .parse()
                .ok()?;
            let subject = f.next().unwrap_or_default();
            let date = f.next().unwrap_or_default().to_string();
            // A discard backup: "mergewell discarded: a.rs, b.rs".
            if let Some(files) = subject.split_once(DISCARD_PREFIX).map(|(_, f)| f) {
                return Some(StashEntry {
                    index,
                    branch: None,
                    message: format!("Discarded: {files}"),
                    date,
                    discarded: true,
                });
            }
            // "On main: mergewell: main" or "WIP on main: abc123 msg".
            let (branch, message) = match subject.split_once(": ") {
                Some((head, rest)) => {
                    let branch = head
                        .strip_prefix("On ")
                        .or_else(|| head.strip_prefix("WIP on "))
                        .map(str::to_string);
                    (branch, rest.to_string())
                }
                None => (None, subject.to_string()),
            };
            let branch = message
                .strip_prefix(STASH_PREFIX)
                .map(str::to_string)
                .or(branch);
            Some(StashEntry {
                index,
                discarded: false,
                branch,
                message,
                date,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tracking() {
        assert_eq!(parse_track("ahead 2, behind 1"), (2, 1));
        assert_eq!(parse_track("behind 3"), (0, 3));
        assert_eq!(parse_track(""), (0, 0));
        assert_eq!(parse_track("gone"), (0, 0));
    }

    #[test]
    fn parses_stashes() {
        let out = "stash@{0}\0On feature: mergewell: feature\u{0}2026-11-16\n\
                   stash@{1}\0WIP on main: abc1234 Fix thing\u{0}2026-11-15\n";
        let s = parse_stash_list(out);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].index, s[0].branch.as_deref()), (0, Some("feature")));
        assert_eq!((s[1].index, s[1].branch.as_deref()), (1, Some("main")));
        assert_eq!(s[1].message, "abc1234 Fix thing");
        assert_eq!(s[1].date, "2026-11-15");
    }
}
