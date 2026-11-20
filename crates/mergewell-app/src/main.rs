//! Mergewell: a lightweight Git client for GitHub, GitLab and Codeberg.

mod accounts_ui;
mod browser;
mod commit;
mod highlight;
mod local;
mod my_repos;
mod prs;
mod remote;
mod state;
mod watch;

use std::path::{Path, PathBuf};

use accounts_ui::{AccountsUi, Provider, Secret};
use iced::widget::{button, column, container, row, text, text_editor, text_input};
use iced::{Element, Fill, Font, Length, Task};
use mergewell_core::{PullOutcome, Repository};
use mergewell_forge::{Account, AccountStore, FileContent, ForgeClient, GitHubBrowser, RepoRef};

use browser::{Browser, Tab};
use local::{BranchOption, BranchUi, CommitDraft, LocalRepo};
use mergewell_core::SwitchMode;
use prs::{NewPrForm, Noun, PrAction, PrPanel};
use remote::{BranchContent, RemoteRepo};

fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .subscription(App::subscription)
        .title("Mergewell")
        .window(iced::window::Settings {
            size: iced::Size::new(1000.0, 720.0),
            // Matches StartupWMClass in mergewell.desktop, so the desktop
            // shows the right name and icon for the window.
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "mergewell".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
}

/// Where new clones go unless the user picks another folder.
const DEFAULT_CLONE_DIR: &str = "~/Mergewell";

struct App {
    url_input: String,
    clone_dir: String,
    path_input: String,
    view: View,
    github: GitHubBrowser,
    accounts: AccountStore,
    /// `Some` while the Accounts screen is open.
    accounts_ui: Option<AccountsUi>,
    /// The commit message being written; survives refreshes.
    commit_summary: String,
    commit_body: text_editor::Content,
    /// The step in progress in the branch bar.
    branch_ui: BranchUi,
    /// Pull requests of the open repository.
    prs: PrPanel,
    /// Recently opened repos, kept between runs.
    state: state::AppState,
    /// The "Your repositories" screen and its cached list.
    my_repos: my_repos::MyRepos,
    /// Label of the operation running in the background, if any.
    busy: Option<&'static str>,
    /// The background operation is loading a different repo (browse or
    /// clone), so the current one is hidden behind a loading message.
    switching_repo: bool,
    notice: Option<String>,
    error: Option<String>,
}

// One instance for the whole app, so variant size differences don't matter.
#[allow(clippy::large_enum_variant)]
enum View {
    Empty,
    Local(LocalRepo),
    Remote(Box<RemoteRepo>),
}

#[derive(Debug, Clone)]
enum Message {
    UrlChanged(String),
    CloneDirChanged(String),
    PathChanged(String),

    Browse,
    Browsed(Result<Box<RemoteRepo>, String>),
    BranchSelected(String),
    BranchSearch(String),
    BranchSearchResults(String, Result<Vec<String>, String>),
    BranchLoaded(Result<Box<BranchContent>, String>),
    TabSelected(Tab),
    OpenDir(String),
    OpenFile(String),
    FileLoaded(String, Result<FileContent, String>),
    CloseFile,
    OpenCommit(String),
    CommitLoaded(String, Result<mergewell_core::CommitDetail, String>),
    CloseCommit,
    SelectDiffFile(usize),
    OpenWeb(String),

    Clone,
    CloneUrl(String),
    Cloned(Result<PathBuf, String>),

    Open,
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
    PrsLoaded(Result<Vec<mergewell_forge::PullRequest>, String>),
    PrsRefresh,
    OpenPr(u64),
    PrFilesLoaded(u64, Result<Vec<mergewell_core::FileDiff>, String>),
    ClosePr,
    SelectPrFile(usize),
    CheckoutPr(u64),
    NewPrStart,
    NewPrTitle(String),
    NewPrBody(text_editor::Action),
    NewPrTarget(String),
    NewPrDraft(bool),
    NewPrSubmit,
    NewPrCancel,
    PrCreated(Result<mergewell_forge::PullRequest, String>),
    PrConfirm(PrAction),
    PrCancelConfirm,
    PrRun(PrAction),
    PrActionDone(u64, PrAction, Result<(), String>),
    PrMergeMethod(mergewell_forge::MergeMethod),
    PrDeleteBranch(bool),
    ShowAccounts,
    HideAccounts,
    ProviderPicked(Provider),
    AccountHostChanged(String),
    AccountTokenChanged(String),
    OpenTokenPage,
    SignIn,
    ImportGhCli,
    SignedIn(Result<(Account, Secret), String>),
    RemoveAccountStart(usize),
    RemoveAccountConfirm(usize),
    RemoveAccountCancel,
    OpenRecent(PathBuf),
    ClearRecent,
    ShowMyRepos,
    HideMyRepos,
    ReloadMyRepos,
    MyReposLoaded(Vec<my_repos::RepoGroup>),
    MyReposFilter(String),
    BrowseUrl(String),
    OAuthStart,
    OAuthCode(Result<mergewell_forge::oauth::DeviceCode, String>),
    OAuthOpen,
    OAuthCancel,
    /// The background renewal job refreshed one or more tokens.
    TokensRefreshed,
    SelectStash(usize),
    SelectStashFile(usize),
    RemoteDone(Result<String, String>),
}

impl App {
    fn boot() -> (Self, Task<Message>) {
        let accounts = AccountStore::load(AccountStore::default_path());
        sync_git_credentials(&accounts);
        let mut app = Self {
            url_input: String::new(),
            clone_dir: DEFAULT_CLONE_DIR.to_string(),
            path_input: String::new(),
            view: View::Empty,
            github: github_client(&accounts),
            accounts,
            accounts_ui: None,
            commit_summary: String::new(),
            commit_body: text_editor::Content::new(),
            branch_ui: BranchUi::Idle,
            prs: PrPanel::default(),
            state: state::AppState::load(state::AppState::default_path()),
            my_repos: my_repos::MyRepos::default(),
            busy: None,
            switching_repo: false,
            notice: None,
            error: None,
        };

        // `mergewell <url>` browses it; `mergewell <path>` opens a local repo.
        let task = match std::env::args().nth(1) {
            Some(arg) if looks_like_url(&arg) => {
                app.url_input = arg;
                app.start_browse()
            }
            Some(arg) => {
                app.open(PathBuf::from(arg), true);
                Task::none()
            }
            // No argument (e.g. launched from the menu): reopen the last repo.
            None => {
                let last = app.state.existing_recent().next().cloned();
                if let Some(last) = last {
                    app.open(last, false);
                }
                Task::none()
            }
        };
        (app, task)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::UrlChanged(v) => self.url_input = v,
            Message::CloneDirChanged(v) => self.clone_dir = v,
            Message::PathChanged(v) => self.path_input = v,

            Message::Browse => return self.start_browse(),
            Message::Browsed(result) => {
                self.busy = None;
                self.switching_repo = false;
                match result {
                    Ok(repo) => {
                        self.prs = PrPanel::default();
                        self.view = View::Remote(repo);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Message::BranchSelected(branch) => {
                if let View::Remote(repo) = &mut self.view
                    && repo.select_branch(branch.clone())
                    && let Some((client, forge)) = repo.loader()
                {
                    return Task::perform(
                        in_background(move || {
                            remote::load_branch(&client, &forge, &branch).map(Box::new)
                        }),
                        Message::BranchLoaded,
                    );
                }
            }
            Message::BranchSearch(query) => {
                if let View::Remote(repo) = &mut self.view
                    && repo.set_branch_query(query.clone())
                    && let Some((client, forge)) = repo.loader()
                {
                    let q = query.trim().to_string();
                    return Task::perform(
                        in_background(move || {
                            let found = client
                                .search_branches(&forge, &q)
                                .map_err(|e| e.to_string());
                            (query, found)
                        }),
                        |(query, found)| Message::BranchSearchResults(query, found),
                    );
                }
            }
            Message::BranchSearchResults(query, found) => {
                // Search failures aren't worth an error banner: the listed
                // branches still work.
                if let (View::Remote(repo), Ok(found)) = (&mut self.view, found) {
                    repo.add_search_results(&query, found);
                }
            }
            Message::BranchLoaded(result) => match result {
                Ok(content) => {
                    if let View::Remote(repo) = &mut self.view {
                        repo.branch_loaded(*content);
                    }
                }
                Err(e) => self.error = Some(e),
            },
            Message::TabSelected(tab) => {
                match &mut self.view {
                    View::Local(repo) => repo.set_tab(tab),
                    View::Remote(repo) => repo.set_tab(tab),
                    View::Empty => {}
                }
                if tab == Tab::PullRequests && self.prs.list.is_none() && !self.prs.loading {
                    return self.load_prs();
                }
            }
            Message::OpenDir(dir) => {
                if let Some(browser) = self.browser_mut() {
                    browser.open_dir(dir);
                }
            }
            Message::OpenFile(path) => match &mut self.view {
                // On disk: read the file directly.
                View::Local(repo) => repo.open_file(path),
                // Browsing: download it from the forge.
                View::Remote(repo) => {
                    if let (Some((client, forge)), Some(branch)) =
                        (repo.loader(), repo.branch().map(str::to_string))
                        && let Some(size) =
                            repo.browser_mut().and_then(|b| b.start_file(path.clone()))
                    {
                        return Task::perform(
                            in_background(move || {
                                let result = client
                                    .file(&forge, &branch, &path, size)
                                    .map_err(|e| e.to_string());
                                (path, result)
                            }),
                            |(path, result)| Message::FileLoaded(path, result),
                        );
                    }
                }
                View::Empty => {}
            },
            Message::FileLoaded(path, result) => {
                let failed = result.as_ref().err().cloned();
                if let Some(browser) = self.browser_mut() {
                    match result {
                        Ok(content) => browser.file_loaded(&path, content),
                        Err(_) => browser.close_file(),
                    }
                }
                if failed.is_some() {
                    self.error = failed;
                }
            }
            Message::CloseFile => {
                if let Some(browser) = self.browser_mut() {
                    browser.close_file();
                }
            }
            Message::OpenCommit(sha) => {
                if !self
                    .browser_mut()
                    .is_some_and(|b| b.start_commit(sha.clone()))
                {
                    return Task::none();
                }
                match &self.view {
                    // On disk: `git show`.
                    View::Local(repo) => {
                        let workdir = repo.workdir.clone();
                        return Task::perform(
                            in_background(move || {
                                let result = Repository::discover(&workdir)
                                    .and_then(|r| r.commit_detail(&sha))
                                    .map_err(|e| e.to_string());
                                (sha, result)
                            }),
                            |(sha, result)| Message::CommitLoaded(sha, result),
                        );
                    }
                    // Browsing: one API request.
                    View::Remote(repo) => {
                        if let Some((client, forge)) = repo.loader() {
                            return Task::perform(
                                in_background(move || {
                                    let result =
                                        client.commit(&forge, &sha).map_err(|e| e.to_string());
                                    (sha, result)
                                }),
                                |(sha, result)| Message::CommitLoaded(sha, result),
                            );
                        }
                    }
                    View::Empty => {}
                }
            }
            Message::CommitLoaded(sha, result) => match result {
                Ok(detail) => {
                    if let Some(browser) = self.browser_mut() {
                        browser.commit_loaded(&sha, detail);
                    }
                }
                Err(e) => {
                    self.error = Some(e);
                    if let Some(browser) = self.browser_mut() {
                        browser.close_commit();
                    }
                }
            },
            Message::CloseCommit => {
                if let Some(browser) = self.browser_mut() {
                    browser.close_commit();
                }
            }
            Message::SelectDiffFile(index) => {
                if let Some(browser) = self.browser_mut() {
                    browser.select_diff_file(index);
                }
            }
            Message::OpenWeb(url) => {
                if let Err(e) = std::process::Command::new("xdg-open").arg(&url).spawn() {
                    self.error = Some(format!("Couldn't open a browser: {e}"));
                }
            }

            Message::Clone => return self.start_clone(),
            Message::CloneUrl(url) => {
                self.my_repos.visible = false;
                self.url_input = url;
                return self.start_clone();
            }
            Message::Cloned(result) => {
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

            Message::Open => self.open(PathBuf::from(expand_home(&self.path_input)), true),
            Message::Refresh => self.reload(),
            Message::Fetch => {
                return self.run_local("Fetching…", |repo| {
                    repo.fetch()?;
                    Ok("Fetched.".into())
                });
            }
            Message::Pull => {
                return self.run_local("Pulling…", |repo| {
                    Ok(match repo.pull()? {
                        PullOutcome::UpToDate => "Already up to date.".into(),
                        PullOutcome::FastForwarded { commits: 1 } => "Pulled 1 commit.".into(),
                        PullOutcome::FastForwarded { commits } => {
                            format!("Pulled {commits} commits.")
                        }
                    })
                });
            }
            Message::Push => {
                return self.run_local("Pushing…", |repo| {
                    repo.push()?;
                    Ok("Pushed.".into())
                });
            }
            Message::SelectChange(path) => {
                if let View::Local(repo) = &mut self.view {
                    repo.select_change(path);
                }
            }
            Message::ToggleStage(path, stage) => {
                self.with_local_repo(|repo, changes| {
                    let Some(change) = changes.iter().find(|c| c.path == path) else {
                        return Ok(());
                    };
                    if stage {
                        repo.stage(&[change])
                    } else {
                        repo.unstage(&[change])
                    }
                });
            }
            Message::StageAll => {
                self.with_local_repo(|repo, _| repo.stage_all());
            }
            Message::UnstageAll => {
                self.with_local_repo(|repo, _| repo.unstage_all());
            }
            Message::CommitSummaryChanged(v) => self.commit_summary = v,
            Message::CommitBodyAction(action) => self.commit_body.perform(action),
            Message::Commit => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let summary = self.commit_summary.trim().to_string();
                if summary.is_empty() || local.staged_count() == 0 {
                    return Task::none();
                }
                let body = self.commit_body.text();
                let workdir = local.workdir.clone();
                self.busy = Some("Committing…");
                self.clear_messages();
                return Task::perform(
                    in_background(move || {
                        let repo = Repository::discover(&workdir).map_err(|e| e.to_string())?;
                        repo.commit(&summary, &body).map_err(|e| e.to_string())
                    }),
                    Message::Committed,
                );
            }
            Message::Committed(result) => {
                self.busy = None;
                match result {
                    Ok(sha) => {
                        self.notice = Some(format!(
                            "Committed {}: {}",
                            sha.get(..7).unwrap_or(&sha),
                            self.commit_summary.trim()
                        ));
                        self.commit_summary.clear();
                        self.commit_body = text_editor::Content::new();
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload();
            }
            Message::BranchPicked(option) => {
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
            Message::SwitchBranch(target, mode) => self.switch_branch(target, mode),
            Message::BranchUiCancel => self.branch_ui = BranchUi::Idle,
            Message::NewBranchStart => {
                self.branch_ui = BranchUi::NewBranch {
                    name: String::new(),
                    error: None,
                };
            }
            Message::RenameBranchStart => {
                if let View::Local(local) = &self.view {
                    self.branch_ui = BranchUi::Rename {
                        name: local.current_branch().unwrap_or_default().to_string(),
                        error: None,
                    };
                }
            }
            Message::BranchNameInput(value) => match &mut self.branch_ui {
                BranchUi::NewBranch { name, error } | BranchUi::Rename { name, error } => {
                    *name = value;
                    *error = None;
                }
                _ => {}
            },
            Message::BranchNameSubmit => self.submit_branch_name(),
            Message::DeleteBranchStart => self.start_delete_branch(),
            Message::DeleteBranchConfirm => {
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
            Message::DeleteRemoteToggled(on) => {
                if let BranchUi::ConfirmDelete { also_remote, .. } = &mut self.branch_ui {
                    *also_remote = on;
                }
            }
            Message::ShowAccounts => {
                self.my_repos.visible = false;
                self.accounts_ui = Some(AccountsUi {
                    gh_available: mergewell_forge::github::gh_cli_token().is_some(),
                    ..AccountsUi::default()
                });
            }
            Message::HideAccounts => self.accounts_ui = None,
            Message::ProviderPicked(p) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.provider = p;
                    ui.error = None;
                }
            }
            Message::AccountHostChanged(v) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.host = v;
                    ui.error = None;
                }
            }
            Message::AccountTokenChanged(v) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.token = v;
                    ui.error = None;
                }
            }
            Message::OpenTokenPage => {
                if let Some(ui) = &self.accounts_ui {
                    let url = mergewell_forge::accounts::token_page(ui.provider.kind(), &ui.host());
                    return self.update(Message::OpenWeb(url));
                }
            }
            Message::SignIn => {
                if let Some(ui) = &mut self.accounts_ui {
                    let (kind, host, token) =
                        (ui.provider.kind(), ui.host(), ui.token.trim().to_string());
                    ui.signing_in = true;
                    ui.error = None;
                    return Task::perform(
                        in_background(move || {
                            mergewell_forge::accounts::verify_token(kind, &host, &token)
                                .map(|account| (account, Secret(token)))
                                .map_err(|e| e.to_string())
                        }),
                        Message::SignedIn,
                    );
                }
            }
            Message::ImportGhCli => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.signing_in = true;
                    ui.error = None;
                    return Task::perform(
                        in_background(|| {
                            let token = mergewell_forge::github::gh_cli_token()
                                .ok_or("The GitHub CLI isn't signed in.")?;
                            mergewell_forge::accounts::verify_token(
                                mergewell_forge::ForgeKind::GitHub,
                                "github.com",
                                &token,
                            )
                            .map(|account| (account, Secret(token)))
                            .map_err(|e| e.to_string())
                        }),
                        Message::SignedIn,
                    );
                }
            }
            Message::OpenRecent(path) => self.open(path, true),
            Message::ClearRecent => self.state.clear_recent(),
            Message::ShowMyRepos => {
                self.accounts_ui = None;
                self.my_repos.visible = true;
                if self.my_repos.groups.is_none() {
                    return self.load_my_repos();
                }
            }
            Message::HideMyRepos => self.my_repos.visible = false,
            Message::ReloadMyRepos => return self.load_my_repos(),
            Message::MyReposLoaded(groups) => {
                self.my_repos.loading = false;
                self.my_repos.groups = Some(groups);
            }
            Message::MyReposFilter(filter) => self.my_repos.filter = filter,
            Message::BrowseUrl(url) => {
                self.my_repos.visible = false;
                self.url_input = url;
                return self.start_browse();
            }
            Message::OAuthStart => {
                if let Some(ui) = &mut self.accounts_ui
                    && let Some(app) =
                        mergewell_forge::oauth::app_for(ui.provider.kind(), &ui.host())
                {
                    ui.signing_in = true;
                    ui.error = None;
                    return Task::perform(
                        in_background(move || {
                            mergewell_forge::oauth::start_device_flow(app)
                                .map_err(|e| e.to_string())
                        }),
                        Message::OAuthCode,
                    );
                }
            }
            Message::OAuthCode(result) => {
                let Some(ui) = &mut self.accounts_ui else {
                    return Task::none();
                };
                match result {
                    Ok(code) => {
                        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        ui.device = Some(code.clone());
                        ui.cancel = Some(cancel.clone());
                        let wait = Task::perform(
                            in_background(move || {
                                let token = mergewell_forge::oauth::wait_for_token(&code, &cancel)
                                    .map_err(|e| e.to_string())?;
                                let mut account = mergewell_forge::accounts::verify_token(
                                    code.app.kind,
                                    code.app.host,
                                    &token.access_token,
                                )
                                .map_err(|e| e.to_string())?;
                                account.method = mergewell_forge::accounts::SignInMethod::Browser;
                                let secret = token.to_secret();
                                Ok((account, Secret(secret)))
                            }),
                            Message::SignedIn,
                        );
                        // Copy the code and open the approval page straight away.
                        return Task::batch([self.update(Message::OAuthOpen), wait]);
                    }
                    Err(e) => {
                        ui.signing_in = false;
                        ui.error = Some(format!("Couldn't start signing in: {e}"));
                    }
                }
            }
            Message::OAuthOpen => {
                if let Some(code) = self.accounts_ui.as_ref().and_then(|ui| ui.device.clone()) {
                    let open = self.update(Message::OpenWeb(code.browser_url().to_string()));
                    return Task::batch([iced::clipboard::write(code.user_code), open]);
                }
            }
            Message::OAuthCancel => {
                if let Some(ui) = &mut self.accounts_ui {
                    if let Some(cancel) = ui.cancel.take() {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    ui.device = None;
                    ui.signing_in = false;
                }
            }
            Message::TokensRefreshed => {
                sync_git_credentials(&self.accounts);
                self.github = github_client(&self.accounts);
            }
            Message::SignedIn(result) => {
                // A cancelled browser sign-in finishing late: ignore it.
                if let (Err(e), Some(ui)) = (&result, &self.accounts_ui)
                    && e.contains("cancelled")
                    && ui.device.is_none()
                {
                    return Task::none();
                }
                if let Some(ui) = &mut self.accounts_ui {
                    ui.device = None;
                    ui.cancel = None;
                }
                let saved = result.and_then(|(account, token)| {
                    self.accounts
                        .add(account.clone(), &token.0)
                        .map(|()| account)
                        .map_err(|e| e.to_string())
                });
                if let Some(ui) = &mut self.accounts_ui {
                    ui.signing_in = false;
                    match saved {
                        Ok(account) => {
                            ui.token.clear();
                            ui.host.clear();
                            self.notice = Some(format!(
                                "Signed in to {} as @{}.",
                                account.host, account.username
                            ));
                            self.github = github_client(&self.accounts);
                            sync_git_credentials(&self.accounts);
                            self.my_repos.groups = None;
                        }
                        Err(e) => ui.error = Some(format!("Couldn't sign in: {e}")),
                    }
                }
            }
            Message::RemoveAccountStart(i) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.confirm_remove = Some(i);
                }
            }
            Message::RemoveAccountCancel => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.confirm_remove = None;
                }
            }
            Message::RemoveAccountConfirm(i) => {
                if let Some(account) = self.accounts.accounts().get(i).cloned() {
                    match self.accounts.remove(&account) {
                        Ok(()) => {
                            self.notice = Some(format!(
                                "Removed @{} on {}.",
                                account.username, account.host
                            ));
                            self.github = github_client(&self.accounts);
                            sync_git_credentials(&self.accounts);
                            self.my_repos.groups = None;
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
                if let Some(ui) = &mut self.accounts_ui {
                    ui.confirm_remove = None;
                }
            }
            Message::PrsLoaded(result) => {
                self.prs.loading = false;
                self.prs.list = Some(result);
            }
            Message::PrsRefresh => return self.load_prs(),
            Message::OpenPr(number) => {
                if let Some(pr) = self.prs.find(number).cloned()
                    && let Some((client, forge)) = self.pr_context()
                {
                    self.prs.open_pr(pr);
                    return Task::perform(
                        in_background(move || {
                            let files = client
                                .pull_request_files(&forge, number)
                                .map_err(|e| e.to_string());
                            (number, files)
                        }),
                        |(n, files)| Message::PrFilesLoaded(n, files),
                    );
                }
            }
            Message::PrFilesLoaded(number, files) => self.prs.files_loaded(number, files),
            Message::ClosePr => self.prs.open = None,
            Message::SelectPrFile(i) => self.prs.select_file(i),
            Message::CheckoutPr(number) => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let Some((client, _)) = self.pr_context() else {
                    return Task::none();
                };
                let noun = self.prs.noun;
                let branch = noun.local_branch(number);
                let pr_ref = client.pull_request_ref(number);
                let stash = !local.changes().is_empty();
                let mode = if stash {
                    SwitchMode::StashChanges
                } else {
                    SwitchMode::BringChanges
                };
                let label = noun.number(number);
                return self.run_local("Checking out…", move |repo| {
                    repo.checkout_pull_request(&pr_ref, &branch, mode)?;
                    Ok(if stash {
                        format!(
                            "Checked out {label} as {branch}. Your uncommitted changes are stashed on the previous branch."
                        )
                    } else {
                        format!("Checked out {label} as {branch}.")
                    })
                });
            }
            Message::NewPrStart => {
                let View::Local(local) = &self.view else {
                    return Task::none();
                };
                let Some(source) = local.current_branch().map(str::to_string) else {
                    return Task::none();
                };
                let branches = local.branches();
                let mut targets: Vec<String> = branches
                    .local
                    .iter()
                    .map(|b| b.name.clone())
                    .chain(branches.remote_only.iter().cloned())
                    .filter(|b| *b != source)
                    .collect();
                targets.dedup();
                let target = branches
                    .default
                    .clone()
                    .filter(|d| targets.contains(d))
                    .or_else(|| targets.first().cloned())
                    .unwrap_or_else(|| "main".into());
                self.prs.new = Some(NewPrForm {
                    title: local
                        .latest_commit_summary()
                        .unwrap_or_else(|| source.clone()),
                    body: text_editor::Content::new(),
                    source,
                    target,
                    targets,
                    draft: false,
                    error: None,
                    submitting: false,
                });
            }
            Message::NewPrTitle(v) => {
                if let Some(f) = &mut self.prs.new {
                    f.title = v;
                }
            }
            Message::NewPrBody(action) => {
                if let Some(f) = &mut self.prs.new {
                    f.body.perform(action);
                }
            }
            Message::NewPrTarget(v) => {
                if let Some(f) = &mut self.prs.new {
                    f.target = v;
                }
            }
            Message::NewPrDraft(v) => {
                if let Some(f) = &mut self.prs.new {
                    f.draft = v;
                }
            }
            Message::NewPrCancel => self.prs.new = None,
            Message::NewPrSubmit => {
                let (View::Local(local), Some((client, forge))) = (&self.view, self.pr_context())
                else {
                    return Task::none();
                };
                let Some(form) = &mut self.prs.new else {
                    return Task::none();
                };
                let new = mergewell_forge::NewPullRequest {
                    title: form.title.trim().to_string(),
                    body: form.body.text().trim().to_string(),
                    source_branch: form.source.clone(),
                    target_branch: form.target.clone(),
                    draft: form.draft,
                };
                form.submitting = true;
                form.error = None;
                let needs_push = !local.has_upstream();
                let workdir = local.workdir.clone();
                return Task::perform(
                    in_background(move || {
                        if needs_push {
                            Repository::discover(&workdir)
                                .and_then(|r| r.push())
                                .map_err(|e| format!("Couldn't publish the branch: {e}"))?;
                        }
                        client
                            .create_pull_request(&forge, &new)
                            .map_err(|e| e.to_string())
                    }),
                    Message::PrCreated,
                );
            }
            Message::PrCreated(result) => match result {
                Ok(pr) => {
                    let number = pr.number;
                    self.notice = Some(format!(
                        "Opened {} {}.",
                        self.prs.noun.singular(),
                        self.prs.noun.number(number)
                    ));
                    self.prs.new = None;
                    match &mut self.prs.list {
                        Some(Ok(list)) => list.insert(0, pr),
                        _ => self.prs.list = Some(Ok(vec![pr])),
                    }
                    self.reload();
                    return self.update(Message::OpenPr(number));
                }
                Err(e) => {
                    if let Some(f) = &mut self.prs.new {
                        f.submitting = false;
                        f.error = Some(e);
                    }
                }
            },
            Message::PrConfirm(action) => self.prs.confirm = Some(action),
            Message::PrCancelConfirm => self.prs.confirm = None,
            Message::PrMergeMethod(m) => self.prs.merge_method = Some(m),
            Message::PrDeleteBranch(on) => self.prs.delete_branch = on,
            Message::PrRun(action) => {
                let (Some(open), Some((client, forge))) = (
                    self.prs.open.as_ref().map(|o| o.pr.clone()),
                    self.pr_context(),
                ) else {
                    return Task::none();
                };
                let method = self
                    .prs
                    .merge_method
                    .unwrap_or(mergewell_forge::MergeMethod::Merge);
                let delete = self.prs.delete_branch;
                self.prs.acting = true;
                self.clear_messages();
                let number = open.number;
                return Task::perform(
                    in_background(move || {
                        let result = match action {
                            PrAction::MarkReady => client.mark_ready(&forge, &open),
                            PrAction::Merge => {
                                client.merge_pull_request(&forge, &open, method, delete)
                            }
                            PrAction::Close => client.close_pull_request(&forge, open.number),
                        };
                        (number, action, result.map_err(|e| e.to_string()))
                    }),
                    |(n, a, r)| Message::PrActionDone(n, a, r),
                );
            }
            Message::PrActionDone(number, action, result) => {
                self.prs.acting = false;
                self.prs.confirm = None;
                let label = self.prs.noun.number(number);
                match result {
                    Ok(()) => match action {
                        PrAction::MarkReady => {
                            self.prs.update_pr(number, |p| {
                                p.draft = false;
                                p.title = mergewell_forge::strip_draft_prefix(&p.title);
                            });
                            self.notice = Some(format!("Marked {label} as ready."));
                        }
                        PrAction::Merge => {
                            self.prs.remove_pr(number);
                            self.notice = Some(format!("Merged {label}."));
                            // Pull the merge into a local copy, if one is open.
                            if matches!(self.view, View::Local(_)) {
                                return self.update(Message::Fetch);
                            }
                        }
                        PrAction::Close => {
                            self.prs.remove_pr(number);
                            self.notice = Some(format!("Closed {label}."));
                        }
                    },
                    Err(e) => self.error = Some(format!("Couldn't update {label}: {e}")),
                }
            }
            Message::FilesChanged => {
                // A background operation reloads when it finishes; don't
                // refresh underneath it.
                if self.busy.is_none() {
                    self.reload();
                }
            }
            Message::SelectStash(index) => {
                if let View::Local(repo) = &mut self.view {
                    repo.select_stash(index);
                }
            }
            Message::SelectStashFile(index) => {
                if let View::Local(repo) = &mut self.view {
                    repo.select_stash_file(index);
                }
            }
            Message::StashChanges => {
                if self.with_local_repo(|repo, _| repo.stash_changes()) {
                    self.notice = Some(
                        "Stashed your changes on this branch. Restore them from the banner above."
                            .into(),
                    );
                }
            }
            Message::RestoreStash(index) => {
                if self.with_local_repo(|repo, _| repo.restore_stash(index)) {
                    self.notice = Some("Restored your stashed changes.".into());
                }
            }
            Message::DropStashStart(index) => {
                self.branch_ui = BranchUi::ConfirmDropStash { index };
            }
            Message::DropStashConfirm(index) => {
                if self.with_local_repo(|repo, _| repo.drop_stash(index)) {
                    self.notice = Some("Discarded the stashed changes.".into());
                }
                self.branch_ui = BranchUi::Idle;
            }
            Message::RemoteDone(result) => {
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

    fn clear_messages(&mut self) {
        self.notice = None;
        self.error = None;
    }

    /// Which forge and repo a URL points at: well-known hosts, plus hosts
    /// you have an account on (self-hosted servers on custom domains).
    fn detect_forge(&self, url: &str) -> Option<RepoRef> {
        mergewell_forge::detect_with(url, |host| self.accounts.for_host(host).map(|a| a.kind))
    }

    /// An API client for a repo's forge, signed in with your account for
    /// that host if you have one. github.com falls back to `GITHUB_TOKEN` or
    /// the GitHub CLI login.
    fn client_for(&self, r: &RepoRef) -> ForgeClient {
        if r.host == "github.com" {
            return ForgeClient::GitHub(self.github.clone());
        }
        let token = self.accounts.for_host(&r.host).and_then(|a| a.token().ok());
        ForgeClient::new(r.kind, &r.host, token)
    }

    /// Lists every signed-in account's repositories in the background.
    fn load_my_repos(&mut self) -> Task<Message> {
        if self.my_repos.loading {
            return Task::none();
        }
        self.my_repos.loading = true;
        let accounts = self.accounts.accounts().to_vec();
        Task::perform(
            in_background(move || my_repos::load(accounts)),
            Message::MyReposLoaded,
        )
    }

    /// Hints plus recently opened repos.
    fn empty_view(&self) -> Element<'_, Message> {
        let mut col = column![
            text("Paste a repository URL and press Browse to look around without downloading it.")
                .size(16),
            text("Clone puts a copy on your drive so you can pull, edit and commit.").size(14),
        ]
        .spacing(6)
        .align_x(iced::Center)
        .max_width(640);
        if !self.accounts.accounts().is_empty() {
            col = col.push(iced::widget::Space::new().height(8)).push(
                button("Show your repositories")
                    .on_press(Message::ShowMyRepos)
                    .padding([8, 16]),
            );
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
                .on_press(Message::OpenRecent(path.clone()))
                .into()
            }))
            .spacing(2);
            col = col.push(iced::widget::Space::new().height(20)).push(
                container(
                    column![
                        row![
                            text("Recent").size(15).font(bold()).width(Fill),
                            button(text("Clear").size(12))
                                .style(button::secondary)
                                .padding([3, 8])
                                .on_press(Message::ClearRecent),
                        ]
                        .align_y(iced::Center),
                        list,
                    ]
                    .spacing(8),
                )
                .padding(12)
                .width(Fill)
                .style(container::rounded_box),
            );
        }
        container(col).center(Fill).into()
    }

    /// The forge client and repo behind the open repository's PRs.
    fn pr_context(&self) -> Option<(ForgeClient, RepoRef)> {
        match &self.view {
            View::Remote(repo) => repo.loader(),
            View::Local(repo) => {
                let forge = repo.forge()?.clone();
                Some((self.client_for(&forge), forge))
            }
            View::Empty => None,
        }
    }

    fn load_prs(&mut self) -> Task<Message> {
        let Some((client, forge)) = self.pr_context() else {
            return Task::none();
        };
        self.prs.noun = Noun::from_client(&client);
        self.prs.merge_methods = client.merge_methods().to_vec();
        if self
            .prs
            .merge_method
            .is_none_or(|m| !self.prs.merge_methods.contains(&m))
        {
            self.prs.merge_method = self.prs.merge_methods.first().copied();
        }
        self.prs.loading = true;
        Task::perform(
            in_background(move || client.pull_requests(&forge).map_err(|e| e.to_string())),
            Message::PrsLoaded,
        )
    }

    /// Fills in the forge for a repo on disk, including self-hosted hosts
    /// you have an account on.
    fn with_forge(&self, mut repo: LocalRepo) -> LocalRepo {
        let forge = repo.remote_url().and_then(|u| self.detect_forge(u));
        repo.set_forge(forge);
        repo
    }

    /// The Files/Commits browser of whatever is open.
    fn browser_mut(&mut self) -> Option<&mut Browser> {
        match &mut self.view {
            View::Local(repo) => Some(repo.browser_mut()),
            View::Remote(repo) => repo.browser_mut(),
            View::Empty => None,
        }
    }

    /// Where `url` would be cloned to, if it's already there as a clone of
    /// that same repository.
    fn existing_clone(&self, url: &str) -> Option<PathBuf> {
        let name = mergewell_core::repo_name_from_url(url)?;
        let dest = PathBuf::from(expand_home(&self.clone_dir)).join(name);
        let repo = Repository::discover(&dest).ok()?;
        if repo.workdir() != dest {
            return None; // dest is just a folder inside some other repo
        }
        let remote = repo.primary_remote()?;
        same_repository(&remote.url, url).then_some(dest)
    }

    fn start_browse(&mut self) -> Task<Message> {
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
            Message::Browsed,
        )
    }

    fn start_clone(&mut self) -> Task<Message> {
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
            Message::Cloned,
        )
    }

    /// Runs a quick local Git change (staging, branches, stashes) on the open
    /// repo, then refreshes. Returns whether it succeeded; errors are shown.
    fn with_local_repo(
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

    fn switch_branch(&mut self, target: String, mode: SwitchMode) {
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
    fn submit_branch_name(&mut self) {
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
    fn start_delete_branch(&mut self) {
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
    fn run_local(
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
            Message::RemoteDone,
        )
    }

    fn open(&mut self, path: PathBuf, report_errors: bool) {
        match LocalRepo::load(&path) {
            Ok(repo) => {
                let repo = self.with_forge(repo);
                // A different repo gets a fresh commit message.
                if !matches!(&self.view, View::Local(old) if old.workdir == repo.workdir) {
                    self.prs = PrPanel::default();
                    self.branch_ui = BranchUi::Idle;
                    self.commit_summary.clear();
                    self.commit_body = text_editor::Content::new();
                }
                self.path_input = repo.workdir.display().to_string();
                self.state.remember(&repo.workdir);
                self.view = View::Local(repo);
                self.clear_messages();
            }
            Err(e) if report_errors => self.error = Some(e.to_string()),
            Err(_) => {}
        }
    }

    fn reload(&mut self) {
        if let View::Local(local) = &self.view {
            match local.reloaded() {
                Ok(repo) => self.view = View::Local(self.with_forge(repo)),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }

    /// Watch the repository on disk, if one is open.
    fn subscription(&self) -> iced::Subscription<Message> {
        let watcher = match &self.view {
            View::Local(repo) => watch::repo(repo.workdir.clone()),
            _ => iced::Subscription::none(),
        };
        let renewal = if self
            .accounts
            .accounts()
            .iter()
            .any(|a| a.method == mergewell_forge::accounts::SignInMethod::Browser)
        {
            iced::Subscription::run(token_renewal)
        } else {
            iced::Subscription::none()
        };
        iced::Subscription::batch([watcher, renewal])
    }

    fn view(&self) -> Element<'_, Message> {
        let idle = self.busy.is_none();
        let has_url = !self.url_input.trim().is_empty();

        let url_bar = row![
            text_input(
                "Repository URL, e.g. github.com/owner/repo",
                &self.url_input
            )
            .on_input(Message::UrlChanged)
            .on_submit_maybe((idle && has_url).then_some(Message::Browse))
            .padding(8),
            button("Browse")
                .on_press_maybe((idle && has_url).then_some(Message::Browse))
                .padding([8, 16]),
            button("Clone")
                .style(button::secondary)
                .on_press_maybe((idle && has_url).then_some(Message::Clone))
                .padding([8, 16]),
            text("into").size(14),
            text_input("Folder", &self.clone_dir)
                .on_input(Message::CloneDirChanged)
                .padding(8)
                .width(Length::Fixed(160.0)),
            button("Your repos")
                .style(button::secondary)
                .on_press_maybe(
                    (!self.accounts.accounts().is_empty()).then_some(Message::ShowMyRepos)
                )
                .padding([8, 16]),
            button(text(match self.accounts.accounts().len() {
                0 => "Sign in".to_string(),
                n => format!("Accounts ({n})"),
            }))
            .style(button::secondary)
            .on_press(Message::ShowAccounts)
            .padding([8, 16]),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let open_bar = row![
            text_input("…or open a repository already on disk", &self.path_input)
                .on_input(Message::PathChanged)
                .on_submit(Message::Open)
                .padding(8),
            button("Open")
                .style(button::secondary)
                .on_press(Message::Open)
                .padding([8, 16]),
            button("Refresh")
                .style(button::secondary)
                .on_press_maybe(matches!(self.view, View::Local(_)).then_some(Message::Refresh))
                .padding([8, 16]),
        ]
        .spacing(8);

        let mut content = column![url_bar, open_bar].spacing(10).padding(16);

        // While another repo loads, its label replaces the old repo below.
        if let Some(label) = self.busy
            && !self.switching_repo
        {
            content = content.push(text(label).style(text::primary));
        }
        if let Some(notice) = &self.notice {
            content = content.push(text(notice).style(text::success));
        }
        if let Some(error) = &self.error {
            content = content.push(text(error).style(text::danger));
        }

        if let Some(ui) = &self.accounts_ui {
            return content.push(ui.view(self.accounts.accounts())).into();
        }
        if self.my_repos.visible {
            let clone_dir = PathBuf::from(expand_home(&self.clone_dir));
            return content.push(self.my_repos.view(idle, &clone_dir)).into();
        }

        if let (Some(label), true) = (self.busy, self.switching_repo) {
            return content
                .push(container(text(label).size(18).style(text::primary)).center(Fill))
                .into();
        }

        content = content.push(match &self.view {
            View::Local(repo) => repo.view(
                idle,
                CommitDraft {
                    summary: &self.commit_summary,
                    body: &self.commit_body,
                    branch_ui: &self.branch_ui,
                    prs: &self.prs,
                },
            ),
            View::Remote(repo) => repo.view(idle, &self.prs),
            View::Empty => self.empty_view(),
        });

        content.into()
    }
}

pub(crate) fn bold() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..Font::DEFAULT
    }
}

/// Runs blocking work (Git subprocesses, HTTP) on a thread and resolves when done.
fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = T> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    async move { rx.await.expect("background task panicked") }
}

/// Whether two remote URLs point at the same repository, ignoring the
/// protocol (https vs SSH), letter case and a trailing `.git`.
fn same_repository(a: &str, b: &str) -> bool {
    match (mergewell_forge::detect(a), mergewell_forge::detect(b)) {
        (Some(x), Some(y)) => {
            x.host == y.host && x.full_name().eq_ignore_ascii_case(&y.full_name())
        }
        _ => {
            let clean = |u: &str| {
                let u = u.trim().trim_end_matches('/');
                u.strip_suffix(".git").unwrap_or(u).to_ascii_lowercase()
            };
            clean(a) == clean(b)
        }
    }
}

/// Every 10 minutes, renews browser sign-ins that expire within 20 minutes
/// (GitLab's last 2 hours), so API calls and Git never hit an expired token.
fn token_renewal() -> impl iced::futures::Stream<Item = Message> {
    use iced::futures::SinkExt;
    iced::stream::channel(
        1,
        async |mut output: iced::futures::channel::mpsc::Sender<Message>| {
            loop {
                let refreshed = in_background(|| {
                    let store = AccountStore::load(AccountStore::default_path());
                    let mut any = false;
                    for account in store.accounts() {
                        if account.needs_refresh(std::time::Duration::from_secs(20 * 60)) {
                            // token() renews and saves it.
                            any |= account.token().is_ok();
                        }
                    }
                    any
                })
                .await;
                if refreshed && output.send(Message::TokensRefreshed).await.is_err() {
                    break;
                }
                in_background(|| std::thread::sleep(std::time::Duration::from_secs(600))).await;
            }
        },
    )
}

/// Lets the Git commands Mergewell runs use your accounts for HTTPS
/// remotes (clone, fetch, pull, push), so Codeberg and GitLab work without
/// setting up Git credentials yourself.
fn sync_git_credentials(accounts: &AccountStore) {
    let creds = accounts
        .accounts()
        .iter()
        .filter_map(|a| {
            Some(mergewell_core::HttpsCredential {
                host: a.host.clone(),
                username: a.git_username(),
                token: a.token().ok()?,
            })
        })
        .collect();
    mergewell_core::set_https_credentials(creds);
}

/// The GitHub client: your Mergewell account for github.com if signed in,
/// otherwise `GITHUB_TOKEN` or the GitHub CLI's login, otherwise anonymous.
fn github_client(accounts: &AccountStore) -> GitHubBrowser {
    accounts
        .for_host("github.com")
        .and_then(|a| a.token().ok())
        .map(|token| GitHubBrowser::new(Some(token)))
        .unwrap_or_else(GitHubBrowser::from_env)
}

fn looks_like_url(arg: &str) -> bool {
    arg.contains("://")
        || arg.starts_with("git@")
        || (!Path::new(arg).exists() && arg.contains('.') && arg.contains('/'))
}

fn expand_home(input: &str) -> String {
    let input = input.trim();
    match (input.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.to_string_lossy())
        }
        _ => input.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::same_repository;

    #[test]
    fn matches_same_repo_across_url_styles() {
        let https = "https://github.com/curxxed-mc/switchboard";
        assert!(same_repository(
            https,
            "https://github.com/curxxed-mc/switchboard.git"
        ));
        assert!(same_repository(
            https,
            "git@github.com:curxxed-mc/switchboard.git"
        ));
        assert!(same_repository(
            https,
            "https://github.com/Curxxed-MC/Switchboard/"
        ));
        assert!(!same_repository(
            https,
            "https://github.com/someone-else/switchboard"
        ));
        assert!(!same_repository(
            https,
            "https://codeberg.org/curxxed-mc/switchboard"
        ));
        assert!(same_repository("/srv/git/thing.git", "/srv/git/thing"));
    }
}
