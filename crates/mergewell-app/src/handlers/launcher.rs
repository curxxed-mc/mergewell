//! Opening repositories: the launcher's input, browsing and cloning, recent repos.

use std::path::PathBuf;

use iced::widget::{button, column, container, row, text, text_editor, text_input};
use iced::{Element, Fill, Length, Task};
use mergewell_core::Repository;

use crate::local::{BranchUi, LocalRepo};
use crate::prs::PrPanel;
use crate::remote::RemoteRepo;
use crate::{
    App, DEFAULT_CLONE_DIR, Message, MyReposMsg, View, bold, expand_home, in_background,
    looks_like_url, same_repository,
};

/// Opening repositories: the launcher's input, browsing and cloning, recent repos.
#[derive(Debug, Clone)]
pub enum LauncherMsg {
    UrlChanged(String),
    CloneDirChanged(String),
    Browsed(Result<Box<RemoteRepo>, String>),
    Clone,
    CloneUrl(String),
    Cloned(Result<PathBuf, String>),
    OpenRecent(PathBuf),
    ClearRecent,
    ShowLauncher,
    HideLauncher,
    /// Enter or the launcher's main button: browse a URL, open a folder.
    Go,
    BrowseUrl(String),
}

impl From<LauncherMsg> for Message {
    fn from(msg: LauncherMsg) -> Self {
        Message::Launcher(msg)
    }
}

impl App {
    pub(crate) fn update_launcher(&mut self, msg: LauncherMsg) -> Task<Message> {
        match msg {
            LauncherMsg::UrlChanged(v) => self.url_input = v,
            LauncherMsg::CloneDirChanged(v) => self.clone_dir = v,
            LauncherMsg::Browsed(result) => {
                self.busy = None;
                self.switching_repo = false;
                match result {
                    Ok(repo) => {
                        self.prs = PrPanel::default();
                        self.repo += 1;
                        self.view = View::Remote(repo);
                        self.launcher_open = false;
                        self.url_input.clear();
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            LauncherMsg::Clone => return self.start_clone(),
            LauncherMsg::CloneUrl(url) => {
                self.my_repos.visible = false;
                self.url_input = url;
                return self.start_clone();
            }
            LauncherMsg::Cloned(result) => {
                self.busy = None;
                self.switching_repo = false;
                match result {
                    Ok(path) => {
                        self.open(path, true);
                        self.notice = Some("Cloned to disk.".into());
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            LauncherMsg::Go => {
                let input = self.url_input.trim().to_string();
                if input.is_empty() {
                    return Task::none();
                }
                if is_url(&input) {
                    return self.start_browse();
                }
                self.clear_messages();
                self.open(PathBuf::from(expand_home(&input)), true);
            }
            LauncherMsg::ShowLauncher => {
                self.launcher_open = true;
                return iced::widget::operation::focus(LAUNCHER_INPUT);
            }
            LauncherMsg::HideLauncher => self.launcher_open = false,
            // Not underneath something running on the open one.
            LauncherMsg::OpenRecent(path) => {
                if self.busy.is_none() {
                    self.open(path, true);
                }
            }
            LauncherMsg::ClearRecent => self.state.clear_recent(),
            LauncherMsg::BrowseUrl(url) => {
                self.my_repos.visible = false;
                self.url_input = url;
                return self.start_browse();
            }
        }
        Task::none()
    }
}

impl App {
    /// Open a repository: one box for a URL or a folder, where clones go,
    /// recently opened repos and your accounts' repos. Shown on the start
    /// screen, and over an open repo from the repo name in the top bar.
    pub(crate) fn launcher_view(&self, idle: bool) -> Element<'_, Message> {
        let input = self.url_input.trim();
        let url = !input.is_empty() && is_url(input);
        let go_label = if url { "Browse" } else { "Open" };

        let mut col = column![
            text("Open a repository").size(20).font(bold()),
            row![
                text_input("Repository URL or folder on disk", &self.url_input)
                    .id(LAUNCHER_INPUT)
                    .on_input(|v| LauncherMsg::UrlChanged(v).into())
                    .on_submit_maybe(
                        (idle && !input.is_empty()).then_some(Message::Launcher(LauncherMsg::Go))
                    )
                    .padding(8),
                button(go_label)
                    .on_press_maybe(
                        (idle && !input.is_empty()).then_some(Message::Launcher(LauncherMsg::Go))
                    )
                    .padding([8, 16]),
                button("Clone")
                    .style(button::secondary)
                    .on_press_maybe((idle && url).then_some(Message::Launcher(LauncherMsg::Clone)))
                    .padding([8, 16]),
            ]
            .spacing(8)
            .align_y(iced::Center),
            row![
                text("Clones go into").size(13).style(text::secondary),
                text_input(DEFAULT_CLONE_DIR, &self.clone_dir)
                    .on_input(|v| LauncherMsg::CloneDirChanged(v).into())
                    .size(13)
                    .padding([4, 8])
                    .width(Length::Fixed(220.0)),
            ]
            .spacing(8)
            .align_y(iced::Center),
        ]
        .spacing(12);

        if let Some(error) = &self.error {
            col = col.push(text(error).size(13).style(text::danger));
        }

        let recent: Vec<&PathBuf> = self.state.existing_recent().collect();
        if !recent.is_empty() {
            let list = column(recent.into_iter().map(|path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                button(
                    column![
                        text(name).size(14).font(bold()),
                        text(path.display().to_string())
                            .size(12)
                            .style(text::secondary),
                    ]
                    .spacing(2),
                )
                .style(button::text)
                .width(Fill)
                .padding([6, 10])
                .on_press_maybe(
                    idle.then(|| Message::Launcher(LauncherMsg::OpenRecent(path.clone()))),
                )
                .into()
            }))
            .spacing(2);
            col = col.push(
                column![
                    row![
                        text("Recent").size(15).font(bold()).width(Fill),
                        button(text("Clear").size(12))
                            .style(button::text)
                            .padding([3, 8])
                            .on_press(Message::Launcher(LauncherMsg::ClearRecent)),
                    ]
                    .align_y(iced::Center),
                    list,
                ]
                .spacing(6),
            );
        }

        if !self.accounts.accounts().is_empty() {
            col = col.push(
                button("Your repositories…")
                    .style(button::secondary)
                    .on_press(Message::MyRepos(MyReposMsg::ShowMyRepos))
                    .padding([8, 16]),
            );
        }

        container(col)
            .padding(20)
            .max_width(680)
            .style(container::rounded_box)
            .into()
    }

    /// Where `url` would be cloned to, if it's already there as a clone of
    /// that same repository.
    pub(crate) fn existing_clone(&self, url: &str) -> Option<PathBuf> {
        let name = mergewell_core::repo_name_from_url(url)?;
        let dest = PathBuf::from(expand_home(&self.clone_dir)).join(name);
        let repo = Repository::discover(&dest).ok()?;
        if repo.workdir() != dest {
            return None; // dest is just a folder inside some other repo
        }
        let remote = repo.primary_remote()?;
        same_repository(&remote.url, url).then_some(dest)
    }

    pub(crate) fn start_browse(&mut self) -> Task<Message> {
        self.clear_messages();
        let input = self.url_input.trim().to_string();
        if input.is_empty() {
            self.error = Some("Enter a repository URL to browse.".into());
            return Task::none();
        }

        // Already cloned? Read it from disk instead of asking the forge.
        let url = mergewell_core::normalize_clone_url(&input);
        if let Some(dest) = self.existing_clone(&url) {
            self.open(dest.clone(), true);
            self.notice = Some(format!(
                "Already on your drive at {}, so this is your local copy (nothing downloaded). Use Fetch to check for new commits.",
                dest.display()
            ));
            return Task::none();
        }
        self.busy = Some("Loading repository…");
        self.switching_repo = true;
        let forge = self.detect_forge(&url);
        let client = forge.as_ref().map(|r| self.client_for(r));
        Task::perform(
            in_background(move || RemoteRepo::load(&input, forge, client).map(Box::new)),
            |v| LauncherMsg::Browsed(v).into(),
        )
    }

    pub(crate) fn start_clone(&mut self) -> Task<Message> {
        self.clear_messages();

        let url = mergewell_core::normalize_clone_url(&self.url_input);
        let Some(name) = mergewell_core::repo_name_from_url(&url) else {
            self.error = Some("Enter a repository URL to clone.".into());
            return Task::none();
        };
        let dest = PathBuf::from(expand_home(&self.clone_dir)).join(name);

        if dest.exists() {
            // Re-cloning something you already have: just open it.
            if Repository::discover(&dest).is_ok_and(|r| r.workdir() == dest) {
                self.open(dest.clone(), true);
                self.notice = Some(format!(
                    "Already on disk at {}; opened it instead.",
                    dest.display()
                ));
            } else {
                self.error = Some(format!(
                    "{} already exists and isn't that repository.",
                    dest.display()
                ));
            }
            return Task::none();
        }

        self.busy = Some("Cloning…");
        self.switching_repo = true;
        Task::perform(
            in_background(move || {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                mergewell_core::clone_repository(&url, &dest)
                    .map(|_| dest)
                    .map_err(|e| e.to_string())
            }),
            |v| LauncherMsg::Cloned(v).into(),
        )
    }

    pub(crate) fn open(&mut self, path: PathBuf, report_errors: bool) {
        match LocalRepo::load(&path) {
            Ok(repo) => {
                let repo = self.with_forge(repo);
                // A different repo gets a fresh commit message.
                if !matches!(&self.view, View::Local(old) if old.workdir == repo.workdir) {
                    self.prs = PrPanel::default();
                    self.repo += 1;
                    self.branch_ui = BranchUi::Idle;
                    self.commit_summary.clear();
                    self.commit_body = text_editor::Content::new();
                }
                self.state.remember(&repo.workdir);
                self.launcher_open = false;
                self.url_input.clear();
                self.view = View::Local(repo);
                self.clear_messages();
            }
            Err(e) if report_errors => self.error = Some(e.to_string()),
            Err(_) => {}
        }
    }
}

/// Whether launcher input is a repository URL rather than a folder.
pub(crate) fn is_url(input: &str) -> bool {
    looks_like_url(&expand_home(input))
}

/// The id of the launcher's input, to focus it when the launcher opens.
pub(crate) const LAUNCHER_INPUT: &str = "launcher-input";
