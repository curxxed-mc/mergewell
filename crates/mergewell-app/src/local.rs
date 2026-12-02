//! A repository on disk: files, history and changes read locally; stage,
//! commit, fetch, pull and push. Nothing here talks to the forge's API.

use std::io::Read;
use std::path::{Path, PathBuf};

use iced::widget::{
    Space, button, checkbox, column, combo_box, container, pick_list, row, scrollable, text,
    text_editor, text_input,
};
use iced::{Element, Fill, Length};
use mergewell_core::{
    Branches, ChangeKind, FileChange, FileDiff, Operation, PullStrategy, Repository, StashEntry,
    SwitchMode, UpstreamStatus,
};
use mergewell_forge::github::MAX_FILE_BYTES;
use mergewell_forge::{FileContent, RepoRef, Tree};

use crate::LocalMsg;
use crate::Message;
use crate::browser::{Browser, CommitLinks, CommitsExtras, Tab, tab_button, tab_strip};
use crate::commit::PreparedDiff;
use crate::conflict_view::ConflictView;
use crate::history_view::{self, HistoryPanel};
use crate::hunk_view::{ChangeDiffs, Side};
use crate::prs::{LocalContext, PrPanel};

/// Widget ids of the commit message boxes.
pub const COMMIT_SUMMARY: &str = "commit-summary";
pub const COMMIT_BODY: &str = "commit-body";

/// Less common actions on a repo on disk, in the top bar's ⋯ menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoAction {
    NewBranch,
    RenameBranch,
    DeleteBranch,
    MergeBranch,
    RebaseBranch,
    UndoCommit,
    Refresh,
    OpenFolder,
    OpenTerminal,
    OpenOnWeb(String),
}

impl std::fmt::Display for RepoAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NewBranch => "New branch…",
            Self::RenameBranch => "Rename branch…",
            Self::DeleteBranch => "Delete branch…",
            Self::MergeBranch => "Merge a branch…",
            Self::RebaseBranch => "Rebase onto a branch…",
            Self::UndoCommit => "Undo last commit",
            Self::Refresh => "Refresh",
            Self::OpenFolder => "Open folder",
            Self::OpenTerminal => "Open in terminal",
            Self::OpenOnWeb(_) => "Open on web",
        })
    }
}

pub struct LocalRepo {
    pub workdir: PathBuf,
    branch: Option<String>,
    upstream: Option<UpstreamStatus>,
    forge: Option<RepoRef>,
    remote_url: Option<String>,
    changes: Vec<FileChange>,
    browser: Browser,
    tab: Tab,
    has_commits: bool,
    /// The last commit is on a remote branch: don't amend or undo it.
    head_pushed: bool,
    /// The last commit isn't the first one.
    head_has_parent: bool,
    branches: Branches,
    stashes: Vec<StashEntry>,
    /// Searchable branch picker, rebuilt whenever the repo reloads.
    branch_combo: combo_box::State<BranchOption>,
    /// Commits with no page on the forge yet.
    unpushed: std::collections::HashSet<String>,
    history: HistoryPanel,
    /// The change selected in the Changes tab and its staged and unstaged
    /// diffs, or its conflicts if it's conflicted.
    selected: Option<String>,
    selected_diffs: Option<ChangeDiffs>,
    selected_conflict: Option<ConflictView>,
    /// A merge, rebase, cherry-pick or revert waiting to be finished.
    operation: Option<Operation>,
    /// `pull.rebase` from git config, if set.
    pull_preference: Option<PullStrategy>,
    /// The stash open in the Stashes tab, its files and the shown diff.
    stash_selected: Option<usize>,
    stash_files: Vec<FileDiff>,
    stash_file: usize,
    stash_diff: Option<PreparedDiff>,
}

/// UI state owned by the app (so a refresh keeps it) that the local view shows.
#[derive(Clone, Copy)]
pub struct CommitDraft<'a> {
    pub summary: &'a str,
    pub body: &'a text_editor::Content,
    pub branch_ui: &'a BranchUi,
    pub prs: &'a PrPanel,
    /// "Amend last commit" is ticked.
    pub amend: bool,
}

/// The branch bar's current step, if any.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BranchUi {
    #[default]
    Idle,
    /// Switching with uncommitted changes: stash or bring them?
    ConfirmSwitch {
        target: String,
    },
    NewBranch {
        name: String,
        error: Option<String>,
    },
    Rename {
        name: String,
        error: Option<String>,
    },
    ConfirmDelete {
        name: String,
        switch_to: String,
        /// Commits lost if only the local branch goes (not on `switch_to`
        /// and not pushed).
        unmerged: usize,
        /// The remote branch it tracks, e.g. `origin/feature`, if it exists.
        upstream: Option<String>,
        /// Commits not on `switch_to` at all: lost if the remote goes too.
        unmerged_total: usize,
        also_remote: bool,
    },
    ConfirmDropStash {
        index: usize,
    },
    /// "Discard all": throw away every uncommitted change?
    ConfirmDiscardAll,
    /// Pull with both sides moved: merge or rebase?
    ConfirmPull,
    /// Give up on the merge/rebase in progress?
    ConfirmAbort,
    /// Merge another branch into this one, or rebase this one onto it.
    Join {
        strategy: PullStrategy,
        options: Vec<String>,
        target: Option<String>,
        /// What it would do, once worked out.
        preview: Option<JoinPreview>,
    },
    /// Cherry-pick or revert a commit?
    ConfirmApply {
        apply: Apply,
        sha: String,
        summary: String,
        is_merge: bool,
    },
}

/// What merging or rebasing onto a branch would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinPreview {
    /// Commits on the other branch that aren't on this one.
    pub incoming: usize,
    /// Commits of this one that a rebase would replay.
    pub replayed: usize,
    /// Of those, already pushed.
    pub pushed: usize,
}

impl JoinPreview {
    /// Blocking.
    pub fn read(workdir: &Path, name: &str, strategy: PullStrategy) -> Result<Self, String> {
        let repo = Repository::discover(workdir).map_err(|e| e.to_string())?;
        let other = repo
            .branch_ref(name)
            .ok_or_else(|| format!("There's no branch {name} any more."))?;
        let rebase = strategy == PullStrategy::Rebase;
        let read = || -> mergewell_core::Result<Self> {
            let incoming = repo.count_commits(&other, "HEAD")?;
            // With nothing to move up to, nothing gets replayed.
            let replays = rebase && incoming > 0;
            Ok(Self {
                incoming,
                replayed: if replays {
                    repo.count_commits("HEAD", &other)?
                } else {
                    0
                },
                pushed: if replays {
                    repo.pushed_since(&other)?
                } else {
                    0
                },
            })
        };
        read().map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    CherryPick,
    Revert,
}

impl Apply {
    pub fn label(self) -> &'static str {
        match self {
            Apply::CherryPick => "Cherry-pick",
            Apply::Revert => "Revert",
        }
    }
}

/// Reads commits for the Commits tab. Blocking.
pub fn read_history(
    repo: &Repository,
    request: &history_view::HistoryRequest,
    limit: usize,
) -> Result<Vec<mergewell_core::CommitInfo>, String> {
    let rev = match &request.branch {
        Some(name) => Some(
            repo.branch_ref(name)
                .ok_or_else(|| format!("There's no branch {name} any more."))?,
        ),
        None => None,
    };
    repo.history(&mergewell_core::HistoryQuery {
        rev,
        filter: request.filter.clone(),
        skip: request.skip,
        limit,
    })
    .map_err(|e| e.to_string())
}

/// An entry in the branch picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchOption {
    pub name: String,
    label: String,
}

impl std::fmt::Display for BranchOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

impl LocalRepo {
    pub fn load(path: &Path) -> mergewell_core::Result<Self> {
        let repo = Repository::discover(path)?;
        let workdir = repo.workdir().to_path_buf();
        let remote_url = repo.primary_remote().map(|r| r.url);
        let changes = repo.status()?;

        let tree = Tree::from_files(repo.list_files()?.into_iter().map(|path| {
            let size = std::fs::symlink_metadata(workdir.join(&path))
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            (path, size)
        }));
        let commits = repo
            .log(history_view::PAGE)?
            .into_iter()
            .map(history_view::summary)
            .collect();
        let readme = tree
            .readme()
            .and_then(|e| match read_file(&workdir, &e.path) {
                FileContent::Text(t) => Some(t),
                _ => None,
            });

        // A repo with uncommitted work opens on Changes; a clean one on Files.
        let tab = if changes.is_empty() {
            Tab::Files
        } else {
            Tab::Changes
        };

        let has_commits = repo.has_commits();
        let mut this = Self {
            has_commits,
            head_pushed: has_commits && repo.head_is_pushed(),
            head_has_parent: has_commits && repo.head_has_parent(),
            branches: repo.branches()?,
            stashes: repo.stashes()?,
            branch_combo: combo_box::State::default(),
            unpushed: if has_commits {
                repo.unpushed().unwrap_or_default().into_iter().collect()
            } else {
                Default::default()
            },
            history: HistoryPanel::default(),
            selected: None,
            selected_diffs: None,
            selected_conflict: None,
            operation: repo.operation(),
            pull_preference: repo.pull_preference(),
            stash_selected: None,
            stash_files: Vec::new(),
            stash_file: 0,
            stash_diff: None,
            branch: repo.current_branch(),
            upstream: repo.upstream_status(),
            forge: remote_url.as_deref().and_then(mergewell_forge::detect),
            remote_url,
            changes,
            browser: Browser::new(tree, commits, readme),
            tab,
            workdir,
        };
        let options = this.branch_options();
        let selected = this.selected_option(&options);
        this.branch_combo = combo_box::State::with_selection(options, selected.as_ref());
        if let Some(first) = this.changes.first().map(|c| c.path.clone()) {
            this.select_change(first);
        }
        Ok(this)
    }

    /// Reloads from disk, keeping the current tab, folder and selection.
    pub fn reloaded(&self) -> mergewell_core::Result<Self> {
        let mut fresh = Self::load(&self.workdir)?;
        fresh.tab = self.tab;
        fresh.browser.keep_position(&self.browser);
        // Search results are for the branch they were found on.
        if fresh.branch == self.branch {
            fresh.history = self.history.clone();
            if let Some((request, count)) = fresh.history.plain()
                && let Ok(repo) = Repository::discover(&fresh.workdir)
            {
                match read_history(&repo, &request, count + 1) {
                    Ok(found) => fresh.history.replace(found, count),
                    // Its branch is gone, say.
                    Err(_) => fresh.history.clear(),
                }
            }
        }
        // Switching or merging can bring the open commit onto this branch.
        if let Some(sha) = fresh.browser.open_commit().map(|c| c.sha.clone())
            && let Ok(repo) = Repository::discover(&fresh.workdir)
        {
            fresh.browser.set_on_head(repo.is_on_head(&sha));
        }
        if let Some(path) = &self.selected
            && fresh.changes.iter().any(|c| &c.path == path)
        {
            fresh.select_change(path.clone());
            // Conflict picks survive a refresh if the file didn't change
            // (saving another file in an editor refreshes too).
            if let (Some(old), Some(new)) =
                (&self.selected_conflict, fresh.selected_conflict.as_mut())
                && old.file == new.file
            {
                new.picks = old.picks.clone();
            }
            // Picked lines go (the diff changed); the focused hunk stays.
            if let (Some(diffs), Some(focus)) = (fresh.selected_diffs.as_mut(), self.hunk_focus()) {
                diffs.keep_focus(Some(focus));
            }
        }
        if let Some(index) = self.stash_selected
            && index < fresh.stashes.len()
        {
            fresh.select_stash(index);
        }
        if fresh.tab == Tab::Stashes && fresh.stashes.is_empty() {
            fresh.tab = Tab::Changes;
        }
        Ok(fresh)
    }

    /// Opens a stash in the Stashes tab and shows its first file.
    pub fn select_stash(&mut self, index: usize) {
        self.stash_selected = Some(index);
        self.stash_files = Repository::discover(&self.workdir)
            .and_then(|r| r.stash_diff(index))
            .unwrap_or_default();
        self.select_stash_file(0);
    }

    pub fn select_stash_file(&mut self, index: usize) {
        self.stash_file = index;
        self.stash_diff = self.stash_files.get(index).cloned().map(PreparedDiff::new);
    }

    /// Shows the diff of one uncommitted change.
    pub fn select_change(&mut self, path: String) {
        let conflicted = self
            .changes
            .iter()
            .any(|c| c.path == path && c.display_kind() == ChangeKind::Conflicted);
        if conflicted {
            self.selected_conflict = Repository::discover(&self.workdir)
                .and_then(|repo| repo.conflict_file(&path))
                .ok()
                .map(|file| ConflictView::new(file, self.operation.as_ref()));
            self.selected_diffs = None;
            self.selected = Some(path);
            return;
        }
        self.selected_conflict = None;
        let diffs = self
            .changes
            .iter()
            .find(|c| c.path == path)
            .and_then(|change| {
                let repo = Repository::discover(&self.workdir).ok()?;
                let staged = change
                    .staged
                    .is_some()
                    .then(|| repo.staged_diff(change).ok().flatten())
                    .flatten();
                let unstaged = change
                    .unstaged
                    .is_some()
                    .then(|| repo.unstaged_diff(change).ok().flatten())
                    .flatten();
                Some(ChangeDiffs::new(staged, unstaged))
            })
            .filter(|d| !d.is_empty());
        self.selected_diffs = diffs;
        self.selected = Some(path);
    }

    /// How many commits a rebase in progress is replaying, and onto which.
    pub fn rebasing(&self) -> Option<(usize, String)> {
        match &self.operation {
            Some(Operation::Rebase {
                total, onto_sha, ..
            }) => Some((*total, onto_sha.clone())),
            _ => None,
        }
    }

    pub fn history_mut(&mut self) -> &mut HistoryPanel {
        &mut self.history
    }

    pub fn history(&self) -> &HistoryPanel {
        &self.history
    }

    pub fn browser(&self) -> &Browser {
        &self.browser
    }

    /// Other branches, as the branch picker names them.
    pub fn other_branches(&self) -> Vec<String> {
        self.branches
            .local
            .iter()
            .filter(|b| !b.is_current)
            .map(|b| b.name.clone())
            .chain(self.branches.remote_only.iter().cloned())
            .collect()
    }

    /// A branch is checked out with nothing half done: it can be merged
    /// into, rebased, cherry-picked onto.
    pub fn can_join(&self) -> bool {
        self.branch.is_some() && self.has_commits && self.operation.is_none()
    }

    /// Cherry-pick or revert for the open commit, whichever makes sense.
    fn commit_actions(&self, free: bool) -> Option<Element<'_, Message>> {
        let detail = self.browser.open_commit()?;
        let apply = match detail.on_head? {
            true => Apply::Revert,
            false => Apply::CherryPick,
        };
        Some(
            button(text(format!("{}…", apply.label())).size(13))
                .style(button::secondary)
                .padding([5, 10])
                .on_press_maybe((free && self.can_join()).then(|| {
                    LocalMsg::ApplyStart(
                        apply,
                        detail.sha.clone(),
                        detail.summary().to_string(),
                        detail.parents.len() > 1,
                    )
                    .into()
                }))
                .into(),
        )
    }

    /// "merge", "rebase", "cherry-pick" or "revert", for messages.
    pub fn operation_noun(&self) -> &'static str {
        match &self.operation {
            Some(Operation::Rebase { .. }) => "rebase",
            Some(Operation::CherryPick) => "cherry-pick",
            Some(Operation::Revert) => "revert",
            _ => "merge",
        }
    }

    pub fn pull_preference(&self) -> Option<PullStrategy> {
        self.pull_preference
    }

    /// The branch and its upstream have both moved.
    pub fn diverged(&self) -> bool {
        self.upstream
            .as_ref()
            .is_some_and(|u| u.ahead > 0 && u.behind > 0)
    }

    /// Files still conflicted.
    pub fn conflicted(&self) -> impl Iterator<Item = &FileChange> {
        self.changes
            .iter()
            .filter(|c| c.display_kind() == ChangeKind::Conflicted)
    }

    pub fn conflict_view(&self) -> Option<&ConflictView> {
        self.selected_conflict.as_ref()
    }

    pub fn conflict_view_mut(&mut self) -> Option<&mut ConflictView> {
        self.selected_conflict.as_mut()
    }

    /// The selected file's diffs, if it has any.
    pub fn diffs(&self) -> Option<&ChangeDiffs> {
        self.selected_diffs.as_ref()
    }

    pub fn diffs_mut(&mut self) -> Option<&mut ChangeDiffs> {
        self.selected_diffs.as_mut()
    }

    /// The selected file's change, as `git status` reported it.
    pub fn selected_file(&self) -> Option<&FileChange> {
        let path = self.selected.as_ref()?;
        self.changes.iter().find(|c| &c.path == path)
    }

    /// The hunk with keyboard focus, for S / U / [ / ].
    pub fn hunk_focus(&self) -> Option<(Side, usize)> {
        self.selected_diffs.as_ref().and_then(|d| d.focus)
    }

    pub fn can_fetch(&self) -> bool {
        self.remote_url.is_some()
    }

    pub fn can_pull(&self) -> bool {
        self.upstream.is_some() && self.operation.is_none()
    }

    /// Commits to push, or a branch with commits that was never pushed.
    pub fn can_push(&self) -> bool {
        if self.operation.is_some() {
            return false;
        }
        match &self.upstream {
            // Behind too: the remote would refuse it until you pull.
            Some(up) => up.ahead > 0 && up.behind == 0,
            None => self.has_commits && self.branch.is_some() && self.remote_url.is_some(),
        }
    }

    /// The tabs shown, in order (Ctrl+1… picks them by position).
    pub fn tabs(&self) -> Vec<Tab> {
        let mut tabs = vec![Tab::Changes, Tab::Files, Tab::Commits];
        if self.forge.is_some() {
            tabs.push(Tab::PullRequests);
        }
        if !self.stashes.is_empty() || self.tab == Tab::Stashes {
            tabs.push(Tab::Stashes);
        }
        tabs
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// The change `delta` rows from the selected one (or the first one),
    /// for moving through the Changes list with the arrow keys.
    pub fn neighbor_change(&self, delta: isize) -> Option<String> {
        let current = self
            .selected
            .as_ref()
            .and_then(|s| self.changes.iter().position(|c| &c.path == s));
        let next = match current {
            Some(i) => i.checked_add_signed(delta)?,
            None => 0,
        };
        self.changes.get(next).map(|c| c.path.clone())
    }

    /// The selected change and whether it's staged.
    pub fn selected_change(&self) -> Option<(String, bool)> {
        let path = self.selected.as_ref()?;
        let change = self.changes.iter().find(|c| &c.path == path)?;
        Some((change.path.clone(), change.staged.is_some()))
    }

    pub fn changes(&self) -> &[FileChange] {
        &self.changes
    }

    pub fn remote_url(&self) -> Option<&str> {
        self.remote_url.as_deref()
    }

    pub fn forge(&self) -> Option<&RepoRef> {
        self.forge.as_ref()
    }

    /// Replaces the forge detected from the remote URL (the app also knows
    /// self-hosted hosts you have accounts on).
    pub fn set_forge(&mut self, forge: Option<RepoRef>) {
        if forge.is_some() {
            self.forge = forge;
        }
    }

    pub fn has_upstream(&self) -> bool {
        self.upstream.is_some()
    }

    /// The newest commit's summary on the current branch.
    pub fn latest_commit_summary(&self) -> Option<String> {
        self.browser.latest_commit_summary()
    }

    pub fn branches(&self) -> &Branches {
        &self.branches
    }

    pub fn current_branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    /// Stashes made on the branch you're on, newest first.
    fn stashes_here(&self) -> impl Iterator<Item = &StashEntry> {
        let here = self.branch.as_deref().unwrap_or("HEAD");
        self.stashes
            .iter()
            .filter(move |s| !s.discarded && s.branch.as_deref() == Some(here))
    }

    /// The last commit can be amended: it exists and isn't pushed.
    pub fn can_amend(&self) -> bool {
        // Mid-merge or mid-rebase, HEAD isn't your commit to rewrite.
        self.has_commits && !self.head_pushed && self.operation.is_none()
    }

    /// The last commit can be taken back: not pushed, not the first.
    pub fn can_undo_commit(&self) -> bool {
        self.can_amend() && self.head_has_parent
    }

    /// Files staged for the next commit. A conflicted file is in the index
    /// but not staged in any useful sense, so it doesn't count.
    pub fn staged_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| c.staged.is_some() && c.display_kind() != ChangeKind::Conflicted)
            .count()
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    pub fn browser_mut(&mut self) -> &mut Browser {
        &mut self.browser
    }

    /// Opens a file straight from the working tree.
    pub fn open_file(&mut self, path: String) {
        if self.browser.start_file(path.clone()).is_some() {
            let content = read_file(&self.workdir, &path);
            self.browser.file_loaded(&path, content);
        }
    }

    /// The folder name, shown in the top bar.
    pub fn name(&self) -> String {
        self.workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workdir.display().to_string())
    }

    /// Top-bar controls: branch picker, Fetch / Pull / Push, and a menu of
    /// less common actions.
    pub fn toolbar(&self, idle: bool) -> Element<'_, Message> {
        let pull_label = match &self.upstream {
            Some(up) if up.behind > 0 => format!("Pull ↓{}", up.behind),
            _ => "Pull".to_string(),
        };
        let push_label = match &self.upstream {
            Some(up) if up.ahead > 0 => format!("Push ↑{}", up.ahead),
            Some(_) => "Push".to_string(),
            // A branch that's never been pushed: publish it.
            None => "Publish branch".to_string(),
        };
        let can_push = self.can_push();
        let behind = self.upstream.as_ref().is_some_and(|u| u.behind > 0);
        let selected = self.selected_option(self.branch_combo.options());

        row![
            combo_box(
                &self.branch_combo,
                "Search branches…",
                selected.as_ref(),
                |v| LocalMsg::BranchPicked(v).into()
            )
            .padding([5, 10])
            .width(Length::Fixed(240.0)),
            Space::new().width(Fill),
            button(text("Fetch").size(14))
                .style(button::secondary)
                .on_press_maybe(
                    (idle && self.can_fetch()).then_some(Message::Local(LocalMsg::Fetch))
                )
                .padding([6, 12]),
            button(text(pull_label).size(14))
                .style(if behind {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press_maybe((idle && self.can_pull()).then_some(Message::Local(LocalMsg::Pull)))
                .padding([6, 12]),
            button(text(push_label).size(14))
                .style(if can_push {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press_maybe((idle && can_push).then_some(Message::Local(LocalMsg::Push)))
                .padding([6, 12]),
        ]
        .spacing(8)
        .align_y(iced::Center)
        .into()
    }

    /// The ⋯ menu's actions, each with whether it's available right now.
    pub fn menu_actions(&self, idle: bool, ui: &BranchUi) -> Vec<(RepoAction, bool)> {
        let free = idle && *ui == BranchUi::Idle;
        let mut actions = vec![
            (RepoAction::NewBranch, free && self.has_commits),
            (RepoAction::RenameBranch, free && self.branch.is_some()),
            (RepoAction::DeleteBranch, free && self.branch.is_some()),
            (
                RepoAction::MergeBranch,
                free && self.can_join() && !self.other_branches().is_empty(),
            ),
            (
                RepoAction::RebaseBranch,
                free && self.can_join() && !self.other_branches().is_empty(),
            ),
            (RepoAction::UndoCommit, free && self.can_undo_commit()),
            (RepoAction::Refresh, idle),
            (RepoAction::OpenFolder, true),
            (RepoAction::OpenTerminal, true),
        ];
        if let Some(f) = &self.forge {
            actions.push((RepoAction::OpenOnWeb(f.web_url()), true));
        }
        actions
    }

    pub fn view<'a>(&'a self, idle: bool, draft: CommitDraft<'a>) -> Element<'a, Message> {
        let tabs = self
            .tabs()
            .into_iter()
            .map(|tab| {
                let label = match tab {
                    Tab::Changes => format!("Changes ({})", self.changes.len()),
                    Tab::Files => "Files".into(),
                    Tab::Commits => "Commits".into(),
                    Tab::PullRequests => self
                        .forge
                        .as_ref()
                        .map(|f| {
                            crate::prs::Noun::from_kind(f.kind)
                                .plural_title()
                                .to_string()
                        })
                        .unwrap_or_default(),
                    Tab::Stashes => format!("Stashes ({})", self.stashes.len()),
                };
                tab_button(label, tab, self.tab)
            })
            .collect();
        let place = match (&self.forge, &self.remote_url) {
            (Some(f), _) => format!("{} · {}", f.kind, f.full_name()),
            (None, Some(url)) => url.clone(),
            (None, None) => "no remote".into(),
        };
        let meta = match &self.upstream {
            Some(up) if up.ahead > 0 || up.behind > 0 => {
                format!(
                    "{place}  ·  ↑{} ↓{} vs {}",
                    up.ahead, up.behind, up.upstream
                )
            }
            Some(up) => format!("{place}  ·  up to date with {}", up.upstream),
            None => format!("{place}  ·  not published"),
        };
        let tabs = tab_strip(tabs, meta);

        let body = match self.tab {
            Tab::Files => self.browser.files_view(None, true),
            Tab::Commits => self.browser.commits_view(CommitsExtras {
                links: self.forge.as_ref().map(|forge| CommitLinks {
                    forge,
                    unpushed: Some(&self.unpushed),
                }),
                header: self
                    .has_commits
                    .then(|| self.history.header(self.other_branches())),
                results: self.history.results(),
                footer: self.history.footer(self.browser.commits().len()),
                actions: self.commit_actions(idle && *draft.branch_ui == BranchUi::Idle),
            }),
            Tab::Changes => self.changes_view(idle, draft),
            Tab::Stashes => self.stashes_view(idle, draft.branch_ui),
            Tab::PullRequests => draft.prs.view(
                idle,
                Some(LocalContext {
                    branch: self.branch.as_deref(),
                    pushed: self.upstream.is_some(),
                    default_branch: self.branches.default.as_deref(),
                }),
            ),
        };

        let mut col = column![tabs].spacing(12);
        if let Some(notices) = self.branch_notices(idle, draft.branch_ui) {
            col = col.push(notices);
        }
        col.push(body).into()
    }

    /// Local branches (with ahead/behind) and remote-only ones, for the picker.
    fn branch_options(&self) -> Vec<BranchOption> {
        let mut options: Vec<BranchOption> = self
            .branches
            .local
            .iter()
            .map(|b| {
                let mut label = b.name.clone();
                if b.ahead > 0 {
                    label.push_str(&format!("  ↑{}", b.ahead));
                }
                if b.behind > 0 {
                    label.push_str(&format!("  ↓{}", b.behind));
                }
                if b.upstream_gone {
                    label.push_str("  (deleted on remote)");
                }
                BranchOption {
                    name: b.name.clone(),
                    label,
                }
            })
            .collect();
        options.extend(self.branches.remote_only.iter().map(|n| BranchOption {
            name: n.clone(),
            label: format!("{n}  (remote)"),
        }));
        options
    }

    fn selected_option(&self, options: &[BranchOption]) -> Option<BranchOption> {
        let current = self.branch.as_deref()?;
        options.iter().find(|o| o.name == current).cloned()
    }

    /// What's in progress and what's left, with Continue / Abort (and Skip
    /// for a rebase).
    fn operation_banner<'a>(
        &'a self,
        idle: bool,
        ui: &'a BranchUi,
    ) -> Option<Element<'a, Message>> {
        let op = self.operation.as_ref()?;
        let left = self.conflicted().count();
        let what = match op {
            Operation::Merge { incoming } => format!("Merging {incoming}"),
            Operation::Rebase {
                onto,
                step,
                total,
                commit,
                ..
            } => match commit {
                Some(c) => {
                    format!("Rebasing onto {onto}: commit {step} of {total}, \u{201c}{c}\u{201d}")
                }
                None => format!("Rebasing onto {onto}: commit {step} of {total}"),
            },
            Operation::CherryPick => "Cherry-picking a commit".into(),
            Operation::Revert => "Reverting a commit".into(),
        };
        let status = match left {
            0 => "All conflicts resolved.".to_string(),
            1 => "1 file still has conflicts.".to_string(),
            n => format!("{n} files still have conflicts."),
        };
        let free = idle && *ui == BranchUi::Idle;
        let noun = match op {
            Operation::Merge { .. } => "merge",
            Operation::Rebase { .. } => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        };
        let mut bar = row![
            column![
                text(what).size(13).font(crate::bold()),
                text(status).size(12).style(text::secondary),
            ]
            .spacing(2)
            .width(Fill),
            button(text(format!("Continue {noun}")).size(13))
                .padding([5, 10])
                .on_press_maybe((free && left == 0).then(|| LocalMsg::ContinueOperation.into())),
        ]
        .spacing(8)
        .align_y(iced::Center);
        if !matches!(op, Operation::Merge { .. }) {
            bar = bar.push(
                button(text("Skip this commit").size(13))
                    .style(button::secondary)
                    .padding([5, 10])
                    .on_press_maybe(free.then(|| LocalMsg::SkipCommit.into())),
            );
        }
        bar = bar.push(
            button(text(format!("Abort {noun}")).size(13))
                .style(button::secondary)
                .padding([5, 10])
                .on_press_maybe(free.then(|| LocalMsg::AbortStart.into())),
        );
        Some(bar.into())
    }

    /// The branch step in progress (switch prompt, new/rename name box,
    /// delete confirmation) and banners for changes stashed on this branch;
    /// `None` when there's nothing to show.
    fn branch_notices<'a>(&'a self, idle: bool, ui: &'a BranchUi) -> Option<Element<'a, Message>> {
        let current = self.branch.as_deref();

        let small = |label: &'static str, msg: Option<Message>| {
            button(text(label).size(13))
                .style(button::secondary)
                .padding([5, 10])
                .on_press_maybe(msg)
        };
        let free = idle && *ui == BranchUi::Idle;
        let mut col = column![].spacing(8);
        let mut any = false;

        let step: Option<Element<'a, Message>> = match ui {
            BranchUi::Idle => None,
            BranchUi::ConfirmSwitch { target } => {
                let n = self.changes.len();
                let from = current.unwrap_or("this branch");
                Some(
                    row![
                        text(format!(
                            "You have {n} uncommitted change{}. Leave them stashed on {from}, or bring them to {target}?",
                            if n == 1 { "" } else { "s" }
                        ))
                        .size(13)
                        .width(Fill),
                        button(text(format!("Stash on {from}")).size(13))
                            .padding([5, 10])
                            .on_press_maybe(idle.then(|| {
                                Message::Local(LocalMsg::SwitchBranch(target.clone(), SwitchMode::StashChanges))
                            })),
                        button(text(format!("Bring to {target}")).size(13))
                            .style(button::secondary)
                            .padding([5, 10])
                            .on_press_maybe(idle.then(|| {
                                Message::Local(LocalMsg::SwitchBranch(target.clone(), SwitchMode::BringChanges))
                            })),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .into(),
                )
            }
            BranchUi::NewBranch { name, error } | BranchUi::Rename { name, error } => {
                let creating = matches!(ui, BranchUi::NewBranch { .. });
                let hint = if creating {
                    format!(
                        "Starts from {}; uncommitted changes come along.",
                        current.unwrap_or("the current commit")
                    )
                } else {
                    format!("Rename {}.", current.unwrap_or("this branch"))
                };
                let mut c = column![
                    row![
                        text_input(
                            if creating {
                                "new-branch-name"
                            } else {
                                "new name"
                            },
                            name
                        )
                        .on_input(|v| LocalMsg::BranchNameInput(v).into())
                        .on_submit(Message::Local(LocalMsg::BranchNameSubmit))
                        .padding(6)
                        .width(Length::Fixed(280.0)),
                        button(text(if creating { "Create" } else { "Rename" }).size(13))
                            .padding([5, 10])
                            .on_press_maybe(
                                (idle && !name.trim().is_empty())
                                    .then_some(Message::Local(LocalMsg::BranchNameSubmit))
                            ),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                        text(hint).size(12).style(text::secondary),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                ]
                .spacing(4);
                if let Some(e) = error {
                    c = c.push(text(e).size(12).style(text::danger));
                }
                Some(c.into())
            }
            BranchUi::ConfirmDelete {
                name,
                switch_to,
                unmerged,
                upstream,
                unmerged_total,
                also_remote,
            } => {
                let lost = if *also_remote {
                    *unmerged_total
                } else {
                    *unmerged
                };
                let warning = match (lost, also_remote) {
                    (0, _) => String::new(),
                    (1, false) => format!(
                        " It has 1 commit that isn't on {switch_to} or pushed anywhere; it will be lost."
                    ),
                    (n, false) => format!(
                        " It has {n} commits that aren't on {switch_to} or pushed anywhere; they will be lost."
                    ),
                    (1, true) => {
                        format!(" It has 1 commit that isn't on {switch_to}; it will be lost.")
                    }
                    (n, true) => {
                        format!(
                            " It has {n} commits that aren't on {switch_to}; they will be lost."
                        )
                    }
                };
                let mut c = column![
                    row![
                        text(format!(
                            "Delete branch {name}? You'll be switched to {switch_to}.{warning}"
                        ))
                        .size(13)
                        .width(Fill)
                        .style(if lost > 0 {
                            text::danger
                        } else {
                            text::default
                        }),
                        button(text(if lost > 0 { "Delete anyway" } else { "Delete" }).size(13))
                            .style(button::danger)
                            .padding([5, 10])
                            .on_press_maybe(
                                idle.then_some(Message::Local(LocalMsg::DeleteBranchConfirm))
                            ),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                ]
                .spacing(6);
                if let Some(upstream) = upstream {
                    c = c.push(
                        checkbox(*also_remote)
                            .label(format!("Also delete {upstream} on the remote"))
                            .text_size(13)
                            .on_toggle_maybe(
                                idle.then_some(|v| LocalMsg::DeleteRemoteToggled(v).into()),
                            ),
                    );
                }
                Some(c.into())
            }
            BranchUi::ConfirmDropStash { .. } => None,
            BranchUi::ConfirmPull => {
                let (ahead, behind) = self
                    .upstream
                    .as_ref()
                    .map_or((0, 0), |u| (u.ahead, u.behind));
                let upstream = self
                    .upstream
                    .as_ref()
                    .map_or("the remote", |u| u.upstream.as_str());
                let commits = |n: usize| format!("{n} commit{}", if n == 1 { "" } else { "s" });
                Some(
                    row![
                        text(format!(
                            "Your branch and {upstream} have both moved ({} here, {} there). \
                             Merge them, or replay your {} on top (rebase)?",
                            commits(ahead),
                            commits(behind),
                            commits(ahead)
                        ))
                        .size(13)
                        .width(Fill),
                        button(text("Merge").size(13))
                            .padding([5, 10])
                            .on_press_maybe(idle.then(|| LocalMsg::PullWith(PullStrategy::Merge).into())),
                        button(text("Rebase").size(13))
                            .padding([5, 10])
                            .on_press_maybe(idle.then(|| LocalMsg::PullWith(PullStrategy::Rebase).into())),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .into(),
                )
            }
            BranchUi::ConfirmAbort => Some(
                row![
                    text("Give up and put everything back as it was before? Conflicts you've resolved are lost.")
                        .size(13)
                        .width(Fill),
                    button(text("Abort").size(13))
                        .style(button::danger)
                        .padding([5, 10])
                        .on_press_maybe(idle.then(|| LocalMsg::AbortOperation.into())),
                    small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into(),
            ),
            BranchUi::Join {
                strategy,
                options,
                target,
                preview,
            } => {
                let here = current.unwrap_or("this branch");
                let rebase = *strategy == PullStrategy::Rebase;
                let n = |n: usize| format!("{n} commit{}", if n == 1 { "" } else { "s" });
                let about = match (target, preview) {
                    (None, _) if rebase => {
                        format!("Replay {here}'s commits on top of which branch?")
                    }
                    (None, _) => format!("Merge which branch into {here}?"),
                    (Some(t), None) => format!("Comparing with {t}…"),
                    (Some(t), Some(p)) if p.incoming == 0 => {
                        format!("{here} already has everything on {t}.")
                    }
                    (Some(t), Some(p)) if rebase && p.replayed == 0 => {
                        format!("{here} has no commits of its own: it moves up to {t}.")
                    }
                    (Some(t), Some(p)) if rebase => {
                        format!("Replay {} of {here} on top of {t}.", n(p.replayed))
                    }
                    (Some(t), Some(p)) => {
                        format!("Merge {} from {t} into {here}.", n(p.incoming))
                    }
                };
                let pushed = preview.map_or(0, |p| p.pushed);
                let mut c = column![
                    row![
                        text(about).size(13).width(Fill),
                        pick_list(options.as_slice(), target.clone(), |b| {
                            LocalMsg::JoinTarget(b).into()
                        })
                        .placeholder("Pick a branch")
                        .text_size(13)
                        .padding([5, 10]),
                        button(text(if rebase { "Rebase" } else { "Merge" }).size(13))
                            .padding([5, 10])
                            .on_press_maybe(
                                (idle && preview.is_some_and(|p| p.incoming > 0))
                                    .then(|| LocalMsg::JoinConfirm.into())
                            ),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                ]
                .spacing(6);
                if pushed > 0 {
                    c = c.push(
                        text(format!(
                            "{} already pushed. Rebasing rewrites them, and the remote then only takes a force push, which Mergewell doesn't do.",
                            match pushed {
                                1 => "1 of those is".to_string(),
                                n => format!("{n} of those are"),
                            }
                        ))
                        .size(12)
                        .style(text::danger),
                    );
                }
                Some(c.into())
            }
            BranchUi::ConfirmApply {
                apply,
                summary,
                is_merge,
                ..
            } => {
                let here = current.unwrap_or("this branch");
                let mut question = match apply {
                    Apply::CherryPick => format!("Copy \u{201c}{summary}\u{201d} onto {here} as a new commit?"),
                    Apply::Revert => format!("Add a commit to {here} that undoes \u{201c}{summary}\u{201d}?"),
                };
                if *is_merge {
                    question.push_str(" It's a merge: its changes are those since its first parent.");
                }
                Some(
                    row![
                        text(question).size(13).width(Fill),
                        button(text(apply.label()).size(13))
                            .padding([5, 10])
                            .on_press_maybe(idle.then(|| LocalMsg::ApplyConfirm.into())),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .into(),
                )
            }
            BranchUi::ConfirmDiscardAll => {
                let n = self.changes.len();
                Some(
                    row![
                        text(format!(
                            "Discard all {n} change{}? A backup is kept: Undo, or restore it from Stashes.",
                            if n == 1 { "" } else { "s" }
                        ))
                        .size(13)
                        .width(Fill),
                        button(text("Discard all").size(13))
                            .style(button::danger)
                            .padding([5, 10])
                            .on_press_maybe(idle.then(|| Message::Local(LocalMsg::Discard(
                                self.changes.iter().map(|c| c.path.clone()).collect()
                            )))),
                        small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .into(),
                )
            }
        };
        if let Some(step) = step {
            any = true;
            col = col.push(container(step).padding(8).style(container::rounded_box));
        }
        if let Some(banner) = self.operation_banner(idle, ui) {
            any = true;
            col = col.push(container(banner).padding(8).style(container::rounded_box));
        }

        for stash in self.stashes_here() {
            let confirming = *ui == BranchUi::ConfirmDropStash { index: stash.index };
            let banner: Element<'a, Message> = if confirming {
                row![
                    text("Discard these stashed changes? This can't be undone.")
                        .size(13)
                        .width(Fill)
                        .style(text::danger),
                    button(text("Discard").size(13))
                        .style(button::danger)
                        .padding([5, 10])
                        .on_press_maybe(
                            idle.then_some(Message::Local(LocalMsg::DropStashConfirm(stash.index)))
                        ),
                    small("Cancel", Some(Message::Local(LocalMsg::BranchUiCancel))),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            } else {
                row![
                    text(format!(
                        "You have changes stashed on this branch ({}).",
                        stash.date
                    ))
                    .size(13)
                    .width(Fill),
                    button(text("Restore").size(13))
                        .padding([5, 10])
                        .on_press_maybe(
                            free.then_some(Message::Local(LocalMsg::RestoreStash(stash.index)))
                        ),
                    small(
                        "Discard",
                        free.then_some(Message::Local(LocalMsg::DropStashStart(stash.index)))
                    ),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            };
            any = true;
            col = col.push(container(banner).padding(8).style(container::rounded_box));
        }

        any.then(|| col.into())
    }

    /// Every stash, from any branch: pick one to see its files and diff,
    /// then restore it onto the current branch or discard it.
    fn stashes_view<'a>(&'a self, idle: bool, ui: &'a BranchUi) -> Element<'a, Message> {
        if self.stashes.is_empty() {
            return text("No stashed changes.").size(14).into();
        }
        let here = self.branch.as_deref().unwrap_or("HEAD");
        let list = self.stashes.iter().map(|s| {
            let from = s.branch.as_deref().unwrap_or("unknown branch");
            let title = if s.message.starts_with("mergewell: ") {
                format!("Changes from {from}")
            } else {
                s.message.clone()
            };
            let mut where_ = format!("on {from}  ·  {}", s.date);
            if from == here {
                where_.push_str("  ·  this branch");
            }
            button(column![
                text(title).size(13),
                text(where_).size(11).style(text::secondary),
            ])
            .style(if self.stash_selected == Some(s.index) {
                button::secondary
            } else {
                button::text
            })
            .width(Fill)
            .padding([4, 8])
            .on_press(Message::Local(LocalMsg::SelectStash(s.index)))
            .into()
        });
        let mut left = column![scrollable(column(list).spacing(2)).height(Fill)]
            .spacing(8)
            .width(Length::Fixed(280.0))
            .height(Fill);

        let Some(selected) = self
            .stash_selected
            .and_then(|i| self.stashes.iter().find(|s| s.index == i))
        else {
            return row![
                left,
                container(text("Select a stash to see what's in it.").size(14)).center(Fill)
            ]
            .spacing(14)
            .into();
        };

        let actions: Element<'a, Message> = if *ui
            == (BranchUi::ConfirmDropStash {
                index: selected.index,
            }) {
            column![
                text("Discard this stash? This can't be undone.")
                    .size(12)
                    .style(text::danger),
                row![
                    button(text("Discard").size(13))
                        .style(button::danger)
                        .padding([5, 10])
                        .on_press_maybe(
                            idle.then_some(Message::Local(LocalMsg::DropStashConfirm(
                                selected.index
                            )))
                        ),
                    button(text("Cancel").size(13))
                        .style(button::secondary)
                        .padding([5, 10])
                        .on_press(Message::Local(LocalMsg::BranchUiCancel)),
                ]
                .spacing(6),
            ]
            .spacing(6)
            .into()
        } else {
            let free = idle && *ui == BranchUi::Idle;
            row![
                button(text(format!("Restore onto {here}")).size(13))
                    .padding([5, 10])
                    .on_press_maybe(
                        free.then_some(Message::Local(LocalMsg::RestoreStash(selected.index)))
                    ),
                button(text("Discard").size(13))
                    .style(button::secondary)
                    .padding([5, 10])
                    .on_press_maybe(
                        free.then_some(Message::Local(LocalMsg::DropStashStart(selected.index)))
                    ),
            ]
            .spacing(6)
            .into()
        };
        left = left.push(actions);

        let files = self.stash_files.iter().enumerate().map(|(i, f)| {
            let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
            button(
                row![
                    text(f.status.letter().to_string()).size(12),
                    text(name).size(13).width(Fill),
                    text(format!("+{}", f.additions))
                        .size(11)
                        .style(text::success),
                    text(format!("−{}", f.deletions))
                        .size(11)
                        .style(text::danger),
                ]
                .spacing(6)
                .align_y(iced::Center),
            )
            .style(if i == self.stash_file {
                button::secondary
            } else {
                button::text
            })
            .width(Fill)
            .padding([3, 6])
            .on_press(Message::Local(LocalMsg::SelectStashFile(i)))
            .into()
        });
        let files = scrollable(column(files).spacing(1))
            .width(Length::Fixed(240.0))
            .height(Fill);

        let diff: Element<'a, Message> = match &self.stash_diff {
            Some(d) => d.view(),
            None => text("No file changes in this stash.").into(),
        };

        row![left, files, diff].spacing(14).height(Fill).into()
    }

    fn changes_view<'a>(&'a self, idle: bool, draft: CommitDraft<'a>) -> Element<'a, Message> {
        let staged = self.staged_count();
        let total = self.changes.len();

        let list: Element<'a, Message> = if self.changes.is_empty() {
            text("No changes. Working tree is clean.").size(14).into()
        } else {
            let rows = self.changes.iter().map(|change| {
                let kind = change.display_kind();
                let is_staged = change.staged.is_some() && kind != ChangeKind::Conflicted;
                let partly =
                    is_staged && change.unstaged.is_some() && kind != ChangeKind::Conflicted;
                let path = change.path.clone();
                let name = change.path.rsplit('/').next().unwrap_or(&change.path);
                let selected = self.selected.as_deref() == Some(change.path.as_str());
                let mut label = row![
                    text(kind.label())
                        .size(11)
                        .style(kind_style(kind, selected))
                        .width(Length::Fixed(62.0)),
                    text(name.to_string()).size(13).width(Fill),
                ]
                .spacing(6)
                .align_y(iced::Center);
                if partly {
                    // Plain secondary text is exactly a selected row's colour.
                    let background = if selected {
                        crate::contrast::selected_row
                    } else {
                        crate::contrast::page
                    };
                    label = label.push(text("partly").size(11).style(crate::contrast::style(
                        crate::contrast::Tone::Secondary,
                        background,
                    )));
                }
                row![
                    checkbox(is_staged).on_toggle_maybe(idle.then(|| {
                        let path = path.clone();
                        move |stage| Message::Local(LocalMsg::ToggleStage(path.clone(), stage))
                    })),
                    button(label)
                        .style(if selected {
                            button::secondary
                        } else {
                            button::text
                        })
                        .width(Fill)
                        .padding([3, 6])
                        .on_press(Message::Local(LocalMsg::SelectChange(path))),
                ]
                .spacing(4)
                .align_y(iced::Center)
                .into()
            });
            scrollable(column(rows).spacing(1)).height(Fill).into()
        };

        let bulk = row![
            text(format!("{staged} of {total} staged"))
                .size(12)
                .style(text::secondary)
                .width(Fill),
            button(text("Stage all").size(12))
                .style(button::secondary)
                .padding([3, 8])
                .on_press_maybe(
                    // Staging a conflicted file marks it resolved, markers
                    // and all: resolve conflicts one by one instead.
                    (idle && staged < total && self.conflicted().next().is_none())
                        .then_some(Message::Local(LocalMsg::StageAll))
                ),
            button(text("Unstage all").size(12))
                .style(button::secondary)
                .padding([3, 8])
                .on_press_maybe(
                    (idle && staged > 0).then_some(Message::Local(LocalMsg::UnstageAll))
                ),
            button(text("Stash").size(12))
                .style(button::secondary)
                .padding([3, 8])
                .on_press_maybe(
                    (idle && total > 0).then_some(Message::Local(LocalMsg::StashChanges))
                ),
            button(text("Discard all…").size(12))
                .style(button::secondary)
                .padding([3, 8])
                .on_press_maybe(
                    (idle && total > 0 && self.has_commits && *draft.branch_ui == BranchUi::Idle)
                        .then_some(Message::Local(LocalMsg::DiscardAllStart))
                ),
        ]
        .spacing(6)
        .align_y(iced::Center);

        let branch = self.branch.as_deref().unwrap_or("HEAD");
        let amend = draft.amend && self.can_amend();
        let has_summary = !draft.summary.trim().is_empty();
        // Amending can change just the message, so needs nothing staged.
        // git refuses to commit while files are still conflicted.
        let can_commit =
            idle && has_summary && (amend || staged > 0) && self.conflicted().next().is_none();
        let commit_label = match (amend, staged) {
            (true, 0) => "Amend last commit".to_string(),
            (true, n) => format!(
                "Amend last commit (+{n} file{})",
                if n == 1 { "" } else { "s" }
            ),
            (false, 0) => "Stage files to commit".to_string(),
            (false, 1) => format!("Commit 1 file to {branch}"),
            (false, n) => format!("Commit {n} files to {branch}"),
        };
        let amend_box = checkbox(amend)
            .label(if self.has_commits && self.head_pushed {
                "Amend last commit (already pushed)"
            } else {
                "Amend last commit"
            })
            .text_size(12)
            .on_toggle_maybe(
                (idle && self.can_amend()).then_some(|v| LocalMsg::AmendToggled(v).into()),
            );
        let commit_box = column![
            text_input("Summary (required)", draft.summary)
                .id(COMMIT_SUMMARY)
                .on_input(|v| LocalMsg::CommitSummaryChanged(v).into())
                .on_submit_maybe(can_commit.then_some(Message::Local(LocalMsg::Commit)))
                .padding(8),
            text_editor(draft.body)
                .id(COMMIT_BODY)
                .placeholder("Description")
                .on_action(|v| LocalMsg::CommitBodyAction(v).into())
                // Ctrl+Enter commits from inside the description too.
                .key_binding(move |press| {
                    if press.modifiers.command()
                        && press.key
                            == iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter)
                    {
                        can_commit.then(|| text_editor::Binding::Custom(LocalMsg::Commit.into()))
                    } else {
                        text_editor::Binding::from_key_press(press)
                    }
                })
                .height(Length::Fixed(80.0))
                .padding(8),
            amend_box,
            button(text(commit_label).width(Fill).align_x(iced::Center))
                .width(Fill)
                .padding([8, 12])
                .on_press_maybe(can_commit.then_some(Message::Local(LocalMsg::Commit))),
        ]
        .spacing(6);

        let left = column![bulk, list, commit_box]
            .spacing(10)
            .width(Length::Fixed(340.0))
            .height(Fill);

        let diff: Element<'a, Message> = match (&self.selected_diffs, &self.selected) {
            (Some(diffs), _) => diffs.view(idle, self.has_commits),
            (None, Some(_)) => text("No text changes to show.").into(),
            (None, None) => container(text("Select a file to see its changes.").size(14))
                .center(Fill)
                .into(),
        };
        let right: Element<'a, Message> = match (&self.selected_conflict, &self.selected) {
            (Some(conflict), _) => conflict.view(idle),
            (None, Some(path)) => column![
                row![
                    text(path.as_str())
                        .size(13)
                        .style(text::secondary)
                        .width(Fill)
                        .wrapping(text::Wrapping::None),
                    button(text("Discard changes").size(12))
                        .style(button::secondary)
                        .padding([3, 8])
                        .on_press_maybe(
                            (idle && self.has_commits)
                                .then(|| Message::Local(LocalMsg::Discard(vec![path.clone()])))
                        ),
                ]
                .spacing(8)
                .align_y(iced::Center),
                diff,
            ]
            .spacing(8)
            .into(),
            (None, None) => diff,
        };

        row![left, right].spacing(14).height(Fill).into()
    }
}

/// Reads a working-tree file for preview, capped at [`MAX_FILE_BYTES`].
fn read_file(workdir: &Path, path: &str) -> FileContent {
    let file = workdir.join(path);
    // Only files themselves: a link can point anywhere (a private key), and
    // a pipe would hang. Show where a link goes instead.
    if !mergewell_core::is_regular(&file) && file.symlink_metadata().is_ok() {
        return match std::fs::read_link(&file) {
            Ok(target) => FileContent::Text(format!("Link to {}", target.display())),
            Err(_) => FileContent::Binary,
        };
    }
    if let Ok(meta) = std::fs::metadata(&file)
        && meta.len() > MAX_FILE_BYTES
    {
        return FileContent::TooLarge(meta.len());
    }
    let mut bytes = Vec::new();
    match std::fs::File::open(workdir.join(path)) {
        Ok(f) => match f.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes) {
            Ok(_) => FileContent::from_bytes(bytes, MAX_FILE_BYTES),
            Err(_) => FileContent::Binary,
        },
        // Deleted but still tracked, or not a regular file.
        Err(_) => FileContent::Text(String::new()),
    }
}

/// The colour of a change's "new" / "deleted" / … label, readable on its
/// row whether or not the row is selected.
fn kind_style(kind: ChangeKind, selected: bool) -> impl Fn(&iced::Theme) -> text::Style {
    use crate::contrast::{self, Tone};
    let background = if selected {
        contrast::selected_row
    } else {
        contrast::page
    };
    move |theme| {
        let tone = match kind {
            ChangeKind::Added | ChangeKind::Untracked => Tone::Success,
            ChangeKind::Deleted | ChangeKind::Conflicted => Tone::Danger,
            _ => return text::default(theme),
        };
        text::Style {
            color: Some(contrast::on(theme, tone, background(theme))),
        }
    }
}
