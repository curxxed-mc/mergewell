//! Working in a repo on disk: staging, committing, branches, stashes, syncing, discard and undo.

use std::path::Path;

use iced::Task;
use iced::widget::text_editor;
use mergewell_core::{
    ApplyOutcome, ContinueOutcome, PullOutcome, PullStrategy, Repository, Side as GitSide,
    SwitchMode,
};

use crate::conflict_view::Choice;
use crate::history_view::{BranchChoice, HistoryRequest, PAGE, SearchKind, next_id};
use crate::hunk_view::{HunkOp, Side};
use crate::local::{
    Apply, BranchOption, BranchUi, JoinPreview, LocalRepo, RepoAction, read_history,
};
use crate::{App, Message, Undo, View, in_background, open_external};
use mergewell_core::Selection;

/// Working in a repo on disk: staging, committing, branches, stashes, syncing, discard and undo.
#[derive(Debug, Clone)]
pub enum LocalMsg {
    Refresh,
    Fetch,
    Pull,
    Push,
    SelectChange(String),
    ToggleStage(String, bool),
    StageAll,
    UnstageAll,
    CommitSummaryChanged(String),
    CommitBodyAction(text_editor::Action),
    Commit,
    Committed(Result<String, String>),
    BranchPicked(BranchOption),
    SwitchBranch(String, SwitchMode),
    BranchUiCancel,
    NewBranchStart,
    RenameBranchStart,
    BranchNameInput(String),
    BranchNameSubmit,
    DeleteBranchStart,
    DeleteBranchConfirm,
    StashChanges,
    RestoreStash(usize),
    DropStashStart(usize),
    DropStashConfirm(usize),
    DeleteRemoteToggled(bool),
    /// The watcher saw relevant changes on disk.
    FilesChanged,
    RepoMenu(RepoAction),
    /// Throws away changes to these files, keeping a backup.
    Discard(Vec<String>),
    DiscardAllStart,
    AmendToggled(bool),
    UndoCommit,
    /// The status bar's Undo button.
    Undo,
    SelectStash(usize),
    SelectStashFile(usize),
    RemoteDone(Result<String, String>),
    /// Clicked a changed line of a hunk (side, hunk, line): pick or unpick it.
    ToggleLine(Side, usize, usize),
    /// Clicked a hunk's header: give it keyboard focus.
    FocusHunk(Side, usize),
    /// `[` / `]`: focus the previous or next hunk.
    MoveHunkFocus(isize),
    /// Stage, unstage or discard a hunk, or its picked lines.
    HunkAction(Side, usize, HunkOp),
    HunkDone(HunkOp, Result<String, String>),
    /// Pull with a merge or rebase (both sides moved).
    PullWith(PullStrategy),
    Pulled(Result<PullOutcome, String>),
    /// Pick how to resolve one conflict of the selected file.
    ConflictPick(usize, Choice),
    /// Resolve a whole file with git's side.
    ResolveFile(String, GitSide),
    /// Write the selected file with its picks and stage it.
    SaveResolution,
    /// Stage a file resolved by hand.
    MarkResolved(String),
    OpenInEditor(String),
    ContinueOperation,
    SkipCommit,
    /// Continuing or skipping finished: the result, what it was ("merge",
    /// "rebase", …) and, for a rebase, how many commits it was
    /// replaying, onto which.
    Continued(
        Result<ContinueOutcome, String>,
        &'static str,
        Option<(usize, String)>,
        /// It was skipped, not continued.
        bool,
    ),
    AbortStart,
    AbortOperation,
    /// Merge a branch into this one, or rebase onto it: pick which.
    JoinStart(PullStrategy),
    JoinTarget(String),
    /// What joining that branch would do.
    JoinPreviewed(String, Result<JoinPreview, String>),
    JoinConfirm,
    Joined(PullStrategy, Result<PullOutcome, String>),
    /// Cherry-pick or revert this commit (its summary; it's a merge).
    ApplyStart(Apply, String, String, bool),
    ApplyConfirm,
    Applied(Apply, Result<ApplyOutcome, String>),
    HistoryText(String),
    HistoryKind(SearchKind),
    HistoryBranch(BranchChoice),
    HistorySearch,
    HistoryMore,
    HistoryClear,
    HistoryLoaded(
        HistoryRequest,
        Result<Vec<mergewell_core::CommitInfo>, String>,
    ),
    /// One file's history.
    FileHistory(String),
    Blame(String),
    /// The number of the read it answers, and the file.
    BlameLoaded(u64, String, Result<Vec<mergewell_core::BlameLine>, String>),
    BlameClose,
}

impl From<LocalMsg> for Message {
    fn from(msg: LocalMsg) -> Self {
        Message::Local(msg)
    }
}

/// A merge or rebase is done, but putting uncommitted changes back clashed.
const STASH_CONFLICTS: &str = "Done, but your uncommitted changes clash with it: resolve the conflicted files. They're also kept in Stashes.";

impl App {
    pub(crate) fn update_local(&mut self, msg: LocalMsg) -> Task<Message> {
        match msg {
            LocalMsg::Discard(paths) => {
                self.branch_ui = BranchUi::Idle;
                let n = paths.len();
                let ok = self.with_local_repo(|repo, changes| {
                    let picked: Vec<&mergewell_core::FileChange> =
                        changes.iter().filter(|c| paths.contains(&c.path)).collect();
                    repo.discard(&picked)
                });
                if ok {
                    self.notice = Some(match paths.as_slice() {
                        [one] => format!("Discarded changes to {one}."),
                        _ => format!("Discarded {n} changes."),
                    });
                    self.undo = Some(Undo::Discard);
                }
            }
            LocalMsg::DiscardAllStart => self.branch_ui = BranchUi::ConfirmDiscardAll,
            LocalMsg::AmendToggled(on) => {
                self.amend = on;
                // Start from the last commit's message, unless one's typed.
                if on
                    && self.commit_summary.trim().is_empty()
                    && let View::Local(local) = &self.view
                    && let Ok((summary, body)) = Repository::discover(&local.workdir)
                        .and_then(|repo| repo.last_commit_message())
                {
                    self.commit_summary = summary;
                    self.commit_body = text_editor::Content::with_text(&body);
                }
            }
            LocalMsg::UndoCommit => {
                let mut message = None;
                let ok = self.with_local_repo(|repo, _| {
                    message = Some(repo.undo_last_commit()?);
                    Ok(())
                });
                if ok && let Some((summary, body)) = message {
                    self.notice = Some(format!(
                        "Undid \"{summary}\". Its changes are staged and its message is back in the box."
                    ));
                    self.commit_summary = summary;
                    self.commit_body = text_editor::Content::with_text(&body);
                    self.amend = false;
                }
            }
            LocalMsg::Undo => match self.undo.take() {
                Some(Undo::Discard) => {
                    if self.with_local_repo(|repo, _| repo.undo_discard()) {
                        self.notice = Some("Brought the discarded changes back.".into());
                    }
                }
                Some(Undo::Commit) => return self.update(Message::Local(LocalMsg::UndoCommit)),
                None => {}
            },
            LocalMsg::RepoMenu(action) => {
                self.menu_open = false;
                return self.update(match action {
                    RepoAction::NewBranch => Message::Local(LocalMsg::NewBranchStart),
                    RepoAction::RenameBranch => Message::Local(LocalMsg::RenameBranchStart),
                    RepoAction::DeleteBranch => Message::Local(LocalMsg::DeleteBranchStart),
                    RepoAction::MergeBranch => LocalMsg::JoinStart(PullStrategy::Merge).into(),
                    RepoAction::RebaseBranch => LocalMsg::JoinStart(PullStrategy::Rebase).into(),
                    RepoAction::UndoCommit => Message::Local(LocalMsg::UndoCommit),
                    RepoAction::Refresh => Message::Local(LocalMsg::Refresh),
                    RepoAction::OpenOnWeb(url) => Message::OpenWeb(url),
                    RepoAction::OpenFolder | RepoAction::OpenTerminal => {
                        let View::Local(local) = &self.view else {
                            return Task::none();
                        };
                        let result = if action == RepoAction::OpenFolder {
                            open_external(&local.workdir)
                                .map_err(|e| format!("Couldn't open the folder: {e}"))
                        } else {
                            open_terminal(&local.workdir)
                        };
                        if let Err(e) = result {
                            self.error = Some(e);
                        }
                        return Task::none();
                    }
                });
            }
            LocalMsg::Refresh => self.reload(),
            LocalMsg::Fetch => {
                return self.run_local("Fetching…", |repo| {
                    repo.fetch()?;
                    Ok("Fetched.".into())
                });
            }
            LocalMsg::Pull => {
                if let View::Local(local) = &self.view
                    && local.diverged()
                {
                    return match local.pull_preference() {
                        Some(strategy) => self.update(LocalMsg::PullWith(strategy).into()),
                        None => {
                            self.branch_ui = BranchUi::ConfirmPull;
                            Task::none()
                        }
                    };
                }
                return self.run_local("Pulling…", |repo| {
                    Ok(match repo.pull()? {
                        PullOutcome::UpToDate => "Already up to date.".into(),
                        PullOutcome::FastForwarded { commits: 1 } => "Pulled 1 commit.".into(),
                        PullOutcome::FastForwarded { commits } => {
                            format!("Pulled {commits} commits.")
                        }
                        PullOutcome::Merged => "Pulled and merged.".into(),
                        PullOutcome::Rebased => "Pulled and rebased your commits.".into(),
                        PullOutcome::Conflicts => "Pulling stopped at conflicts.".into(),
                        PullOutcome::StashConflicts => STASH_CONFLICTS.into(),
                    })
                });
            }
            LocalMsg::Push => {
                return self.run_local("Pushing…", |repo| {
                    repo.push()?;
                    Ok("Pushed.".into())
                });
            }
            LocalMsg::SelectChange(path) => {
                if let View::Local(repo) = &mut self.view {
                    repo.select_change(path);
                }
            }
            LocalMsg::ToggleStage(path, stage) => {
                self.with_local_repo(|repo, changes| {
                    let Some(change) = changes.iter().find(|c| c.path == path) else {
                        return Ok(());
                    };
                    // Staging a conflicted file marks it resolved: only once
                    // its conflict markers are gone.
                    if stage && change.display_kind() == mergewell_core::ChangeKind::Conflicted {
                        return repo.mark_resolved(&path);
                    }
                    if stage {
                        repo.stage(&[change])
                    } else {
                        repo.unstage(&[change])
                    }
                });
            }
            LocalMsg::StageAll => {
                self.with_local_repo(|repo, _| repo.stage_all());
            }
            LocalMsg::UnstageAll => {
                self.with_local_repo(|repo, _| repo.unstage_all());
            }
            LocalMsg::CommitSummaryChanged(v) => self.commit_summary = v,
            LocalMsg::CommitBodyAction(action) => self.commit_body.perform(action),
            LocalMsg::Commit => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let summary = self.commit_summary.trim().to_string();
                let amend = self.amend && local.can_amend();
                if summary.is_empty() || (!amend && local.staged_count() == 0) {
                    return Task::none();
                }
                let body = self.commit_body.text();
                let workdir = local.workdir.clone();
                self.busy = Some(if amend {
                    "Amending…"
                } else {
                    "Committing…"
                });
                self.clear_messages();
                return Task::perform(
                    in_background(move || {
                        let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                        if amend {
                            repo.amend(&summary, &body)
                        } else {
                            repo.commit(&summary, &body)
                        }
                        .map_err(|e| e.to_string())
                    }),
                    |v| LocalMsg::Committed(v).into(),
                );
            }
            LocalMsg::Committed(result) => {
                self.busy = None;
                match result {
                    Ok(sha) => {
                        self.notice = Some(format!(
                            "{} {}: {}",
                            if self.amend { "Amended" } else { "Committed" },
                            sha.get(..7).unwrap_or(&sha),
                            self.commit_summary.trim()
                        ));
                        self.commit_summary.clear();
                        self.commit_body = text_editor::Content::new();
                        self.amend = false;
                        self.undo = Some(Undo::Commit);
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
            }
            LocalMsg::BranchPicked(option) => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                if local.current_branch() == Some(option.name.as_str()) {
                    return Task::none();
                }
                if local.changes().is_empty() {
                    self.switch_branch(option.name, SwitchMode::BringChanges);
                } else {
                    self.branch_ui = BranchUi::ConfirmSwitch {
                        target: option.name,
                    };
                }
            }
            LocalMsg::SwitchBranch(target, mode) => self.switch_branch(target, mode),
            LocalMsg::BranchUiCancel => self.branch_ui = BranchUi::Idle,
            LocalMsg::NewBranchStart => {
                self.branch_ui = BranchUi::NewBranch {
                    name: String::new(),
                    error: None,
                };
            }
            LocalMsg::RenameBranchStart => {
                if let View::Local(local) = &self.view {
                    self.branch_ui = BranchUi::Rename {
                        name: local.current_branch().unwrap_or_default().to_string(),
                        error: None,
                    };
                }
            }
            LocalMsg::BranchNameInput(value) => match &mut self.branch_ui {
                BranchUi::NewBranch { name, error } | BranchUi::Rename { name, error } => {
                    *name = value;
                    *error = None;
                }
                _ => {}
            },
            LocalMsg::BranchNameSubmit => self.submit_branch_name(),
            LocalMsg::DeleteBranchStart => self.start_delete_branch(),
            LocalMsg::DeleteBranchConfirm => {
                if let BranchUi::ConfirmDelete {
                    name,
                    switch_to,
                    also_remote,
                    upstream,
                    ..
                } = std::mem::take(&mut self.branch_ui)
                {
                    let also_remote = also_remote && upstream.is_some();
                    // Deleting on the remote needs the network, so run it in
                    // the background either way.
                    return self.run_local("Deleting branch…", move |repo| {
                        repo.switch_branch(&switch_to, SwitchMode::BringChanges)?;
                        if also_remote {
                            repo.delete_remote_branch(&name)?;
                        }
                        repo.delete_branch(&name)?;
                        Ok(match upstream.filter(|_| also_remote) {
                            Some(up) => format!("Deleted branch {name} and {up}."),
                            None => format!("Deleted branch {name}."),
                        })
                    });
                }
            }
            LocalMsg::DeleteRemoteToggled(on) => {
                if let BranchUi::ConfirmDelete { also_remote, .. } = &mut self.branch_ui {
                    *also_remote = on;
                }
            }
            LocalMsg::FilesChanged => {
                // A background operation reloads when it finishes; don't
                // refresh underneath it.
                if self.busy.is_none() {
                    self.reload();
                }
            }
            LocalMsg::SelectStash(index) => {
                if let View::Local(repo) = &mut self.view {
                    repo.select_stash(index);
                }
            }
            LocalMsg::SelectStashFile(index) => {
                if let View::Local(repo) = &mut self.view {
                    repo.select_stash_file(index);
                }
            }
            LocalMsg::StashChanges => {
                if self.with_local_repo(|repo, _| repo.stash_changes()) {
                    self.notice = Some(
                        "Stashed your changes on this branch. Restore them from the banner above."
                            .into(),
                    );
                }
            }
            LocalMsg::RestoreStash(index) => {
                if self.with_local_repo(|repo, _| repo.restore_stash(index)) {
                    self.notice = Some("Restored your stashed changes.".into());
                }
            }
            LocalMsg::DropStashStart(index) => {
                self.branch_ui = BranchUi::ConfirmDropStash { index };
            }
            LocalMsg::DropStashConfirm(index) => {
                if self.with_local_repo(|repo, _| repo.drop_stash(index)) {
                    self.notice = Some("Discarded the stashed changes.".into());
                }
                self.branch_ui = BranchUi::Idle;
            }
            LocalMsg::ToggleLine(side, hunk, line) => {
                let range = self.modifiers.shift();
                if let View::Local(repo) = &mut self.view
                    && let Some(diffs) = repo.diffs_mut()
                {
                    diffs.toggle_line(side, hunk, line, range);
                }
            }
            LocalMsg::FocusHunk(side, hunk) => {
                if let View::Local(repo) = &mut self.view
                    && let Some(diffs) = repo.diffs_mut()
                {
                    diffs.focus = Some((side, hunk));
                }
            }
            LocalMsg::MoveHunkFocus(delta) => {
                if let View::Local(repo) = &mut self.view
                    && let Some(diffs) = repo.diffs_mut()
                {
                    diffs.move_focus(delta);
                }
            }
            LocalMsg::HunkAction(side, hunk, op) => return self.hunk_action(side, hunk, op),
            LocalMsg::HunkDone(op, result) => {
                self.busy = None;
                match result {
                    Ok(message) => {
                        let did = !message.starts_with("Nothing");
                        self.notice = Some(message);
                        if did && op == HunkOp::Discard {
                            self.undo = Some(Undo::Discard);
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
            }
            LocalMsg::PullWith(strategy) => {
                self.branch_ui = BranchUi::Idle;
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let workdir = local.workdir.clone();
                self.busy = Some(match strategy {
                    PullStrategy::Merge => "Pulling and merging…",
                    PullStrategy::Rebase => "Pulling and rebasing…",
                });
                self.clear_messages();
                return Task::perform(
                    in_background(move || {
                        let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                        repo.pull_with(strategy).map_err(|e| e.to_string())
                    }),
                    |r| LocalMsg::Pulled(r).into(),
                );
            }
            LocalMsg::Pulled(result) => {
                self.busy = None;
                let stopped = matches!(result, Ok(PullOutcome::Conflicts));
                match result {
                    Ok(outcome) => {
                        self.notice = Some(match outcome {
                            PullOutcome::UpToDate => "Already up to date.".into(),
                            PullOutcome::FastForwarded { commits } => format!(
                                "Pulled {commits} commit{}.",
                                if commits == 1 { "" } else { "s" }
                            ),
                            PullOutcome::Merged => "Pulled and merged.".into(),
                            PullOutcome::Rebased => {
                                "Pulled and replayed your commits on top.".into()
                            }
                            PullOutcome::StashConflicts => STASH_CONFLICTS.into(),
                            PullOutcome::Conflicts => {
                                "Stopped at conflicts: resolve each file, then Continue.".into()
                            }
                        })
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
                if stopped {
                    self.show_first_conflict();
                }
            }
            LocalMsg::ConflictPick(conflict, choice) => {
                if let View::Local(repo) = &mut self.view
                    && let Some(view) = repo.conflict_view_mut()
                {
                    view.choose(conflict, choice);
                }
            }
            LocalMsg::ResolveFile(path, side) => {
                if self.with_local_repo(|repo, _| repo.resolve_with(&path, side)) {
                    self.notice = Some(format!("Resolved {path}."));
                    self.show_first_conflict();
                }
            }
            LocalMsg::SaveResolution => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let Some((path, text)) = local
                    .conflict_view()
                    .and_then(|v| Some((v.file.path.clone(), v.resolved()?)))
                else {
                    return Task::none();
                };
                if self.with_local_repo(|repo, _| repo.write_resolution(&path, &text)) {
                    self.notice = Some(format!("Resolved {path}."));
                    self.show_first_conflict();
                }
            }
            LocalMsg::MarkResolved(path) => {
                if self.with_local_repo(|repo, _| repo.mark_resolved(&path)) {
                    self.notice = Some(format!("Marked {path} as resolved."));
                    self.show_first_conflict();
                }
            }
            LocalMsg::OpenInEditor(path) => {
                if let View::Local(local) = &self.view
                    && let Err(e) = editable(&local.workdir.join(&path))
                        .and_then(|()| open_external(local.workdir.join(&path)))
                {
                    self.error = Some(format!("Couldn't open {path}: {e}"));
                }
            }
            LocalMsg::ContinueOperation | LocalMsg::SkipCommit => {
                let skip = matches!(msg, LocalMsg::SkipCommit);
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let workdir = local.workdir.clone();
                let noun = local.operation_noun();
                let replaying = local.rebasing();
                self.busy = Some(if skip { "Skipping…" } else { "Continuing…" });
                self.clear_messages();
                return Task::perform(
                    in_background(move || {
                        let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                        if skip {
                            repo.skip_commit()
                        } else {
                            repo.continue_operation()
                        }
                        .map_err(|e| e.to_string())
                    }),
                    move |r| LocalMsg::Continued(r, noun, replaying.clone(), skip).into(),
                );
            }
            LocalMsg::Continued(result, noun, replaying, skipped) => {
                self.busy = None;
                let done = matches!(result, Ok(ContinueOutcome::Done));
                match result {
                    Ok(ContinueOutcome::Done) => {
                        let mut what = noun.to_string();
                        what[..1].make_ascii_uppercase();
                        self.notice = Some(if skipped && replaying.is_none() {
                            format!("{what} skipped: nothing was applied.")
                        } else {
                            format!("{what} finished.")
                        });
                    }
                    Ok(ContinueOutcome::MoreConflicts) => {
                        self.notice = Some("The next commit has conflicts too.".into())
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
                // git drops a replayed commit that no longer changes
                // anything; say so rather than let it vanish.
                if let (true, Some((total, onto)), View::Local(local)) =
                    (done, replaying, &self.view)
                    && let Ok(kept) = Repository::discover(&local.workdir)
                        .and_then(|r| r.count_commits("HEAD", &onto))
                    && kept < total
                {
                    let n = total - kept;
                    self.notice = Some(format!(
                        "Rebase finished; {n} commit{} left out (skipped, or empty after resolving).",
                        if n == 1 { " was" } else { "s were" },
                    ));
                }
                self.show_first_conflict();
            }
            LocalMsg::JoinStart(strategy) => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let options = local.other_branches();
                self.clear_messages();
                self.branch_ui = BranchUi::Join {
                    strategy,
                    options,
                    target: None,
                    preview: None,
                };
            }
            LocalMsg::JoinTarget(name) => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let BranchUi::Join {
                    strategy,
                    target,
                    preview,
                    ..
                } = &mut self.branch_ui
                else {
                    return Task::none();
                };
                *target = Some(name.clone());
                *preview = None;
                let (workdir, strategy) = (local.workdir.clone(), *strategy);
                return Task::perform(
                    in_background(move || {
                        let read = JoinPreview::read(&workdir, &name, strategy);
                        (name, read)
                    }),
                    |(name, read)| LocalMsg::JoinPreviewed(name, read).into(),
                );
            }
            LocalMsg::JoinPreviewed(name, read) => {
                if let BranchUi::Join {
                    target, preview, ..
                } = &mut self.branch_ui
                    && target.as_deref() == Some(name.as_str())
                {
                    match read {
                        Ok(p) => *preview = Some(p),
                        Err(e) => self.error = Some(e),
                    }
                }
            }
            LocalMsg::JoinConfirm => {
                let BranchUi::Join {
                    strategy,
                    target: Some(name),
                    ..
                } = self.branch_ui.clone()
                else {
                    return Task::none();
                };
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let workdir = local.workdir.clone();
                self.branch_ui = BranchUi::Idle;
                self.busy = Some(match strategy {
                    PullStrategy::Merge => "Merging…",
                    PullStrategy::Rebase => "Rebasing…",
                });
                self.clear_messages();
                return Task::perform(
                    in_background(move || {
                        let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                        let other = repo
                            .branch_ref(&name)
                            .ok_or_else(|| format!("There's no branch {name} any more."))?;
                        repo.join_branch(&other, strategy)
                            .map_err(|e| e.to_string())
                    }),
                    move |r| LocalMsg::Joined(strategy, r).into(),
                );
            }
            LocalMsg::Joined(strategy, result) => {
                self.busy = None;
                let stopped = matches!(result, Ok(PullOutcome::Conflicts));
                match result {
                    Ok(outcome) => {
                        self.notice = Some(
                            match (outcome, strategy) {
                                (PullOutcome::Conflicts, _) => {
                                    "Stopped at conflicts: resolve each file, then Continue."
                                }
                                (PullOutcome::StashConflicts, _) => STASH_CONFLICTS,
                                (PullOutcome::UpToDate, _) => "Already up to date.",
                                (PullOutcome::FastForwarded { .. }, _) => {
                                    "Moved up to it: nothing needed merging."
                                }
                                (_, PullStrategy::Merge) => "Merged.",
                                (_, PullStrategy::Rebase) => "Replayed your commits on top.",
                            }
                            .into(),
                        )
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
                if stopped {
                    self.show_first_conflict();
                }
            }
            LocalMsg::ApplyStart(apply, sha, summary, is_merge) => {
                self.clear_messages();
                self.branch_ui = BranchUi::ConfirmApply {
                    apply,
                    sha,
                    summary,
                    is_merge,
                };
            }
            LocalMsg::ApplyConfirm => {
                let BranchUi::ConfirmApply { apply, sha, .. } = self.branch_ui.clone() else {
                    return Task::none();
                };
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let workdir = local.workdir.clone();
                self.branch_ui = BranchUi::Idle;
                self.busy = Some(match apply {
                    Apply::CherryPick => "Cherry-picking…",
                    Apply::Revert => "Reverting…",
                });
                self.clear_messages();
                return Task::perform(
                    in_background(move || {
                        let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                        match apply {
                            Apply::CherryPick => repo.cherry_pick(&sha),
                            Apply::Revert => repo.revert(&sha),
                        }
                        .map_err(|e| e.to_string())
                    }),
                    move |r| LocalMsg::Applied(apply, r).into(),
                );
            }
            LocalMsg::Applied(apply, result) => {
                self.busy = None;
                let stopped = matches!(result, Ok(ApplyOutcome::Conflicts));
                match result {
                    Ok(ApplyOutcome::Conflicts) => {
                        self.notice =
                            Some("Stopped at conflicts: resolve each file, then Continue.".into())
                    }
                    Ok(ApplyOutcome::Done) => {
                        self.notice = Some(
                            match apply {
                                Apply::CherryPick => "Cherry-picked.",
                                Apply::Revert => "Reverted.",
                            }
                            .into(),
                        )
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
                if stopped {
                    self.show_first_conflict();
                }
            }
            LocalMsg::HistoryText(text) => {
                if let View::Local(local) = &mut self.view {
                    local.history_mut().set_text(text);
                }
            }
            LocalMsg::HistoryKind(kind) => {
                if let View::Local(local) = &mut self.view {
                    local.history_mut().set_kind(kind);
                }
            }
            LocalMsg::HistoryBranch(BranchChoice(branch)) => {
                if let View::Local(local) = &mut self.view {
                    local.history_mut().set_branch(branch);
                }
                return self.update(LocalMsg::HistorySearch.into());
            }
            LocalMsg::HistorySearch => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let request = local.history().request();
                return self.read_history(request);
            }
            LocalMsg::HistoryMore => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let request = local.history().next_page(local.browser().commits().len());
                return self.read_history(request);
            }
            LocalMsg::HistoryClear => {
                if let View::Local(local) = &mut self.view {
                    local.history_mut().clear();
                }
            }
            LocalMsg::HistoryLoaded(request, result) => {
                let View::Local(local) = &mut self.view else {
                    return Task::none();
                };
                match result {
                    Ok(found) => {
                        let latest = local.browser().commits().to_vec();
                        local.history_mut().loaded(&request, &latest, found);
                    }
                    Err(e) => {
                        if local.history_mut().failed(&request) {
                            self.error = Some(e);
                        }
                    }
                }
            }
            LocalMsg::FileHistory(path) => {
                let View::Local(local) = &mut self.view else {
                    return Task::none();
                };
                local.history_mut().clear();
                local.history_mut().set_file(path);
                local.browser_mut().close_commit();
                local.set_tab(crate::browser::Tab::Commits);
                return self.update(LocalMsg::HistorySearch.into());
            }
            LocalMsg::Blame(path) => {
                let View::Local(local) = &mut self.view else {
                    return Task::none();
                };
                let id = next_id();
                local.browser_mut().start_blame(id);
                let workdir = local.workdir.clone();
                return Task::perform(
                    in_background(move || {
                        let result = Repository::discover(&workdir)
                            .and_then(|r| r.blame(&path))
                            .map_err(|e| e.to_string());
                        (path, result)
                    }),
                    move |(path, result)| LocalMsg::BlameLoaded(id, path, result).into(),
                );
            }
            LocalMsg::BlameLoaded(id, path, result) => {
                if let View::Local(local) = &mut self.view {
                    let browser = local.browser_mut();
                    match result {
                        Ok(lines) => {
                            browser.blame_loaded(id, &path, Some(lines));
                        }
                        Err(e) => {
                            if browser.blame_loaded(id, &path, None) {
                                self.error = Some(e);
                            }
                        }
                    }
                }
            }
            LocalMsg::BlameClose => {
                if let View::Local(local) = &mut self.view {
                    local.browser_mut().close_blame();
                }
            }
            LocalMsg::AbortStart => self.branch_ui = BranchUi::ConfirmAbort,
            LocalMsg::AbortOperation => {
                self.branch_ui = BranchUi::Idle;
                return self.run_local("Aborting…", |repo| {
                    repo.abort_operation()?;
                    Ok("Aborted: everything is back as it was.".into())
                });
            }
            LocalMsg::RemoteDone(result) => {
                self.busy = None;
                match result {
                    Ok(msg) => self.notice = Some(msg),
                    Err(e) => self.error = Some(e),
                }
                self.reload();
            }
        }
        Task::none()
    }
}

impl App {
    /// Runs a quick local Git change (staging, branches, stashes) on the open
    /// repo, then refreshes. Returns whether it succeeded; errors are shown.
    pub(crate) fn with_local_repo(
        &mut self,
        op: impl FnOnce(&Repository, &[mergewell_core::FileChange]) -> mergewell_core::Result<()>,
    ) -> bool {
        let View::Local(local) = &self.view else {
            return false;
        };
        let result =
            Repository::discover(&local.workdir).and_then(|repo| op(&repo, local.changes()));
        self.clear_messages();
        let ok = match result {
            Ok(()) => true,
            Err(e) => {
                self.error = Some(e.to_string());
                false
            }
        };
        self.reload();
        ok
    }

    /// Reads commits for the Commits tab in the background.
    fn read_history(&mut self, request: HistoryRequest) -> Task<Message> {
        let View::Local(local) = &mut self.view else {
            return Task::none();
        };
        let request = local.history_mut().start(request);
        let workdir = local.workdir.clone();
        Task::perform(
            in_background(move || {
                let result = Repository::discover(&workdir)
                    .map_err(|e| e.to_string())
                    .and_then(|repo| read_history(&repo, &request, PAGE));
                (request, result)
            }),
            |(request, result)| LocalMsg::HistoryLoaded(request, result).into(),
        )
    }

    pub(crate) fn switch_branch(&mut self, target: String, mode: SwitchMode) {
        let ok = self.with_local_repo(|repo, _| repo.switch_branch(&target, mode));
        self.branch_ui = BranchUi::Idle;
        if ok {
            self.notice = Some(match mode {
                SwitchMode::StashChanges => format!(
                    "Switched to {target}. Your changes are stashed on the previous branch."
                ),
                SwitchMode::BringChanges => format!("Switched to {target}."),
            });
        } else if mode == SwitchMode::BringChanges
            && let Some(e) = &mut self.error
        {
            e.push_str("\n\nTip: choose \"Stash\" to put your changes aside first.");
        }
    }

    /// Creates or renames a branch from the name box.
    pub(crate) fn submit_branch_name(&mut self) {
        let View::Local(local) = &self.view else {
            return;
        };
        let (creating, name) = match &self.branch_ui {
            BranchUi::NewBranch { name, .. } => (true, name.trim().to_string()),
            BranchUi::Rename { name, .. } => (false, name.trim().to_string()),
            _ => return,
        };
        if !creating && local.current_branch() == Some(name.as_str()) {
            self.branch_ui = BranchUi::Idle;
            return;
        }
        let result = Repository::discover(&local.workdir)
            .map_err(|e| e.to_string())
            .and_then(|repo| {
                repo.validate_new_branch_name(&name)?;
                if creating {
                    repo.create_branch(&name)
                } else {
                    repo.rename_current_branch(&name)
                }
                .map_err(|e| e.to_string())
            });
        match result {
            Ok(()) => {
                self.clear_messages();
                self.notice = Some(if creating {
                    format!("Created and switched to {name}.")
                } else {
                    format!("Renamed the branch to {name}.")
                });
                self.branch_ui = BranchUi::Idle;
                self.reload();
            }
            Err(e) => {
                if let BranchUi::NewBranch { error, .. } | BranchUi::Rename { error, .. } =
                    &mut self.branch_ui
                {
                    *error = Some(e);
                }
            }
        }
    }

    /// Works out where to go after deleting the current branch and what
    /// would be lost, then asks for confirmation.
    pub(crate) fn start_delete_branch(&mut self) {
        let View::Local(local) = &self.view else {
            return;
        };
        let Some(name) = local.current_branch().map(str::to_string) else {
            return;
        };
        if !local.changes().is_empty() {
            self.clear_messages();
            self.error = Some("Commit or stash your changes before deleting this branch.".into());
            return;
        }
        let branches = local.branches();
        let switch_to = branches
            .default
            .clone()
            .filter(|d| *d != name && branches.exists(d))
            .or_else(|| {
                branches
                    .local
                    .iter()
                    .find(|b| b.name != name)
                    .map(|b| b.name.clone())
            });
        let Some(switch_to) = switch_to else {
            self.error = Some(format!(
                "{name} is the only branch, so there's nowhere to switch to."
            ));
            return;
        };
        let repo = Repository::discover(&local.workdir).ok();
        let unmerged = repo
            .as_ref()
            .and_then(|r| r.unmerged_commits(&name, &switch_to).ok())
            .unwrap_or(0);
        let unmerged_total = repo
            .as_ref()
            .and_then(|r| r.commits_not_on(&name, &switch_to).ok())
            .unwrap_or(0);
        // Only offer deleting on the remote if the remote branch still exists.
        let upstream_gone = branches.current().is_some_and(|b| b.upstream_gone);
        let upstream = repo
            .as_ref()
            .and_then(|r| r.upstream_of(&name))
            .filter(|_| !upstream_gone)
            .map(|(remote, branch)| format!("{remote}/{branch}"));
        self.clear_messages();
        self.branch_ui = BranchUi::ConfirmDelete {
            name,
            switch_to,
            unmerged,
            upstream,
            unmerged_total,
            also_remote: false,
        };
    }

    /// Runs a network operation on the open local repository off the UI thread.
    /// Stages, unstages or discards a hunk (or its picked lines) of the
    /// selected file, in the background, from the diff as it's shown.
    fn hunk_action(&mut self, side: Side, hunk: usize, op: HunkOp) -> Task<Message> {
        let Some(job) = self.hunk_job(side, hunk, op) else {
            return Task::none();
        };
        self.busy = Some(match op {
            HunkOp::Stage => "Staging…",
            HunkOp::Unstage => "Unstaging…",
            HunkOp::Discard => "Discarding…",
        });
        self.clear_messages();
        Task::perform(in_background(move || job.run()), move |result| {
            LocalMsg::HunkDone(op, result).into()
        })
    }

    /// Everything a hunk action needs, taken from what's on screen.
    pub(crate) fn hunk_job(&self, side: Side, hunk: usize, op: HunkOp) -> Option<HunkJob> {
        let View::Local(local) = &self.view else {
            return None;
        };
        let diffs = local.diffs()?;
        Some(HunkJob {
            workdir: local.workdir.clone(),
            change: local.selected_file()?.clone(),
            patch: diffs.side(side)?.patch()?.clone(),
            selection: diffs.selection(side, hunk),
            op,
        })
    }

    /// On the Changes tab, selects the first file still conflicted.
    fn show_first_conflict(&mut self) {
        let View::Local(local) = &mut self.view else {
            return;
        };
        let first = local.conflicted().next().map(|c| c.path.clone());
        if let Some(path) = first {
            local.set_tab(crate::browser::Tab::Changes);
            local.select_change(path);
        }
    }

    pub(crate) fn run_local(
        &mut self,
        label: &'static str,
        op: impl FnOnce(&Repository) -> mergewell_core::Result<String> + Send + 'static,
    ) -> Task<Message> {
        let View::Local(local) = &self.view else {
            return Task::none();
        };
        let workdir = local.workdir.clone();
        self.busy = Some(label);
        self.clear_messages();
        Task::perform(
            in_background(move || {
                let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                op(&repo).map_err(|e| e.to_string())
            }),
            |v| LocalMsg::RemoteDone(v).into(),
        )
    }

    pub(crate) fn reload(&mut self) {
        if let View::Local(local) = &self.view {
            match local.reloaded() {
                Ok(repo) => self.view = View::Local(self.with_forge(repo)),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }

    /// Fills in the forge for a repo on disk, including self-hosted hosts
    /// you have an account on.
    pub(crate) fn with_forge(&self, mut repo: LocalRepo) -> LocalRepo {
        let forge = repo.remote_url().and_then(|u| self.detect_forge(u));
        repo.set_forge(forge);
        repo
    }
}

/// Whether a file is safe to hand to the desktop to open for editing. It
/// picks an app by the file's type, and for a program that can mean running
/// it, so only plain text that isn't one.
fn editable(path: &Path) -> std::io::Result<()> {
    let refuse = |why: &str| Err(std::io::Error::other(why.to_string()));
    if !mergewell_core::is_regular(path) {
        return refuse("it isn't a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path)?.permissions().mode() & 0o111 != 0 {
            return refuse("it's marked as a program; open it in your editor yourself");
        }
    }
    let launcher = path.extension().is_some_and(|e| {
        ["desktop", "jnlp", "url", "appimage"]
            .iter()
            .any(|l| e.eq_ignore_ascii_case(l))
    });
    let bytes = std::fs::read(path)?;
    if launcher || bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
        return refuse("it isn't plain text; open it in your editor yourself");
    }
    Ok(())
}

/// Opens a terminal in `dir`: `$TERMINAL` if set, else the first common
/// one installed. Terminals start in their working directory.
pub(crate) fn open_terminal(dir: &Path) -> Result<(), String> {
    let mut candidates: Vec<String> = std::env::var("TERMINAL").into_iter().collect();
    candidates.extend(
        [
            "konsole",
            "gnome-terminal",
            "kgx",
            "xfce4-terminal",
            "ptyxis",
            "alacritty",
            "kitty",
            "wezterm",
            "foot",
            "xterm",
        ]
        .map(String::from),
    );
    for term in candidates {
        match std::process::Command::new(&term).current_dir(dir).spawn() {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Couldn't open {term}: {e}")),
        }
    }
    Err("No terminal found. Set $TERMINAL to the one you use.".into())
}

/// A hunk action, ready to run off the UI thread.
pub(crate) struct HunkJob {
    workdir: std::path::PathBuf,
    change: mergewell_core::FileChange,
    patch: mergewell_core::FilePatch,
    selection: Selection,
    op: HunkOp,
}

impl HunkJob {
    /// Runs it; the message for the status bar, or what went wrong.
    pub(crate) fn run(self) -> Result<String, String> {
        let repo = Repository::discover(&self.workdir).map_err(|e| e.to_string())?;
        let (change, patch, selection) = (&self.change, &self.patch, &self.selection);
        let did = match self.op {
            HunkOp::Stage => repo.stage_hunks(change, patch, selection),
            HunkOp::Unstage => repo.unstage_hunks(change, patch, selection),
            HunkOp::Discard => repo.discard_hunks(change, patch, selection),
        }
        .map_err(|e| e.to_string())?;
        if !did {
            return Ok("Nothing to do: that selection has no changes.".to_string());
        }
        let what = match selection {
            Selection::Lines { lines, .. } if lines.len() == 1 => "1 line".to_string(),
            Selection::Lines { lines, .. } => format!("{} lines", lines.len()),
            Selection::Hunks(_) => "1 hunk".to_string(),
        };
        let past = match self.op {
            HunkOp::Stage => "Staged",
            HunkOp::Unstage => "Unstaged",
            HunkOp::Discard => "Discarded",
        };
        Ok(format!("{past} {what} of {}.", change.path))
    }
}
