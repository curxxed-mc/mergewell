//! A repository on disk: files, history and changes read locally, plus
//! fetch and pull. Nothing here talks to the forge's API.

use std::io::Read;
use std::path::{Path, PathBuf};

use iced::widget::{Space, button, column, row, scrollable, text};
use iced::{Element, Fill, Length};
use mergewell_core::{ChangeKind, FileChange, Repository, UpstreamStatus};
use mergewell_forge::github::MAX_FILE_BYTES;
use mergewell_forge::{CommitSummary, FileContent, RepoRef, Tree};

use crate::browser::{Browser, Tab, tab_button};
use crate::{Message, bold};

const LOG_LIMIT: usize = 50;

pub struct LocalRepo {
    pub workdir: PathBuf,
    branch: Option<String>,
    upstream: Option<UpstreamStatus>,
    forge: Option<RepoRef>,
    remote_url: Option<String>,
    changes: Vec<FileChange>,
    browser: Browser,
    tab: Tab,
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
            .log(LOG_LIMIT)?
            .into_iter()
            .map(|c| CommitSummary {
                sha: c.sha,
                summary: c.summary,
                author: c.author,
                date: c.date,
            })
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

        Ok(Self {
            branch: repo.current_branch(),
            upstream: repo.upstream_status(),
            forge: remote_url.as_deref().and_then(mergewell_forge::detect),
            remote_url,
            changes,
            browser: Browser::new(tree, commits, readme),
            tab,
            workdir,
        })
    }

    /// Reloads from disk, keeping the current tab and folder.
    pub fn reloaded(&self) -> mergewell_core::Result<Self> {
        let mut fresh = Self::load(&self.workdir)?;
        fresh.tab = self.tab;
        fresh.browser.keep_position(&self.browser);
        Ok(fresh)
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

    pub fn view(&self, idle: bool) -> Element<'_, Message> {
        let name = self
            .workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workdir.display().to_string());

        let mut meta = Vec::new();
        if let Some(f) = &self.forge {
            meta.push(format!("{} · {}", f.kind, f.full_name()));
        } else if let Some(url) = &self.remote_url {
            meta.push(format!("Remote: {url}"));
        } else {
            meta.push("No remote".into());
        }
        meta.push(format!("on disk at {}", self.workdir.display()));

        let branch = self.branch.as_deref().unwrap_or("detached HEAD");
        let branch_line = match &self.upstream {
            Some(up) => format!(
                "Branch: {branch}  ·  ↑{} ahead  ↓{} behind {}",
                up.ahead, up.behind, up.upstream
            ),
            None => format!("Branch: {branch}  ·  no upstream"),
        };

        let pull_label = match &self.upstream {
            Some(up) if up.behind > 0 => format!("Pull ↓{}", up.behind),
            _ => "Pull".to_string(),
        };

        let header = row![
            column![
                text(name).size(24).font(bold()),
                text(meta.join("  ·  ")).size(13),
                text(branch_line).size(14),
            ]
            .spacing(4)
            .width(Fill),
            button("Open on web")
                .style(button::secondary)
                .on_press_maybe(self.forge.as_ref().map(|f| Message::OpenWeb(f.web_url())))
                .padding([8, 16]),
            button("Fetch")
                .on_press_maybe((idle && self.remote_url.is_some()).then_some(Message::Fetch))
                .padding([8, 16]),
            button(text(pull_label))
                .on_press_maybe((idle && self.upstream.is_some()).then_some(Message::Pull))
                .padding([8, 16]),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let changes_label = format!("Changes ({})", self.changes.len());
        let tabs = row![
            tab_button("Files", Tab::Files, self.tab),
            tab_button("Commits", Tab::Commits, self.tab),
            tab_button(changes_label, Tab::Changes, self.tab),
            Space::new().width(Fill),
            text(format!("{} files", self.browser.tree().len()))
                .size(12)
                .style(text::secondary),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let body = match self.tab {
            Tab::Files => self.browser.files_view(),
            Tab::Commits => self.browser.commits_view(),
            Tab::Changes => self.changes_view(),
        };

        column![header, self.browser.languages_view(), tabs, body]
            .spacing(14)
            .into()
    }

    fn changes_view(&self) -> Element<'_, Message> {
        if self.changes.is_empty() {
            return text("No changes. Working tree is clean.").into();
        }
        let rows = self.changes.iter().map(|change| {
            let kind = change.display_kind();
            let staged = if change.staged.is_some() && kind != ChangeKind::Conflicted {
                "staged"
            } else {
                ""
            };
            let path = match &change.original_path {
                Some(orig) => format!("{orig} → {}", change.path),
                None => change.path.clone(),
            };
            row![
                text(kind.label())
                    .width(Length::Fixed(110.0))
                    .style(kind_style(kind)),
                text(staged).width(Length::Fixed(60.0)).size(12),
                text(path),
            ]
            .spacing(8)
            .into()
        });
        scrollable(column(rows).spacing(6)).height(Fill).into()
    }
}

/// Reads a working-tree file for preview, capped at [`MAX_FILE_BYTES`].
fn read_file(workdir: &Path, path: &str) -> FileContent {
    if let Ok(meta) = std::fs::metadata(workdir.join(path))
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

fn kind_style(kind: ChangeKind) -> fn(&iced::Theme) -> text::Style {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => text::success,
        ChangeKind::Deleted | ChangeKind::Conflicted => text::danger,
        _ => text::default,
    }
}
