//! Mergewell: a lightweight Git client for GitHub, GitLab and Codeberg.

mod accounts_ui;
mod browser;
mod commit;
mod conflict_view;
mod contrast;
mod handlers;
mod highlight;
mod history_view;
mod hunk_view;
mod local;
mod my_repos;
mod prs;
mod remote;
mod settings;
mod shortcuts;
mod state;
mod sync_ui;
#[cfg(test)]
mod ui_tests;
mod watch;

use handlers::{
    browse::BrowseMsg, launcher::LauncherMsg, local::LocalMsg, my_repos::MyReposMsg, prs::PrMsg,
    settings::SettingsMsg,
};
use std::path::{Path, PathBuf};

use accounts_ui::AccountsUi;
use iced::widget::{button, column, container, row, text, text_editor};
use iced::{Element, Fill, Font, Length, Task};
use mergewell_forge::sync::LoginSync;
use mergewell_forge::{AccountStore, ForgeClient, GitHubBrowser, RepoRef};
use sync_ui::SyncUi;

use local::{BranchUi, CommitDraft, LocalRepo, RepoAction};
use prs::PrPanel;
use remote::RemoteRepo;

fn main() -> iced::Result {
    match cli_answer(std::env::args().nth(1).as_deref()) {
        Some(Ok(answer)) => {
            println!("{answer}");
            return Ok(());
        }
        Some(Err(problem)) => {
            eprintln!("{problem}");
            std::process::exit(2);
        }
        None => {}
    }
    iced::application(App::boot, App::update, App::view)
        .subscription(App::subscription)
        .theme(App::theme)
        .title("Mergewell")
        .window(iced::window::Settings {
            size: iced::Size::new(1000.0, 720.0),
            // For X11 without the menu entry installed (a bare AppImage).
            // Wayland only looks at the application id below.
            icon: window_icon(),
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

pub(crate) const VERSION: &str = concat!("Mergewell ", env!("CARGO_PKG_VERSION"));

const USAGE: &str = "\
Usage: mergewell [FOLDER | URL]

Opens a repository on disk, or browses one on GitHub, GitLab or Codeberg
without cloning it. With neither, reopens the last repository.

  -h, --help     Show this
  -V, --version  Show the version";

/// What to print instead of opening the app: an answer, or (for an unknown
/// option) what's wrong. `None` to open it.
fn cli_answer(arg: Option<&str>) -> Option<Result<String, String>> {
    match arg? {
        "-h" | "--help" => Some(Ok(USAGE.into())),
        "-V" | "--version" => Some(Ok(VERSION.into())),
        other if other.starts_with('-') => {
            Some(Err(format!("mergewell: unknown option {other}\n\n{USAGE}")))
        }
        _ => None,
    }
}

fn window_icon() -> Option<iced::window::Icon> {
    let png = include_bytes!("../../../packaging/mergewell.png").as_slice();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    iced::window::icon::from_rgba(pixels, info.width, info.height).ok()
}

/// Where new clones go unless the user picks another folder.
const DEFAULT_CLONE_DIR: &str = "~/Mergewell";

struct App {
    /// The launcher's input: a repository URL or a folder on disk.
    url_input: String,
    clone_dir: String,
    /// The launcher is open over the current repo.
    launcher_open: bool,
    /// The top bar's ⋯ menu is open.
    menu_open: bool,
    /// Keyboard modifiers held right now (Shift+click picks a line range).
    modifiers: iced::keyboard::Modifiers,
    /// The Settings section shown when Settings is open.
    settings_tab: settings::SettingsTab,
    /// The desktop's light/dark preference, for "Follow system".
    system_mode: iced::theme::Mode,
    view: View,
    github: GitHubBrowser,
    accounts: AccountStore,
    /// `Some` while the Accounts screen is open.
    accounts_ui: Option<AccountsUi>,
    /// Syncing logins with other devices.
    sync_ui: SyncUi,
    /// The commit message being written; survives refreshes.
    commit_summary: String,
    commit_body: text_editor::Content,
    /// The step in progress in the branch bar.
    branch_ui: BranchUi,
    /// The next commit replaces the last one.
    amend: bool,
    /// What the status bar's Undo button takes back, if anything.
    undo: Option<Undo>,
    /// Pull requests of the open repository.
    prs: PrPanel,
    /// Changes whenever a different repo is opened.
    repo: u64,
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

/// The last action the status bar offers to take back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undo {
    Discard,
    Commit,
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
    OpenWeb(String),
    /// A key press no widget used; see [`shortcuts`].
    Key(iced::keyboard::Key, iced::keyboard::Modifiers),
    /// Shift/Ctrl/Alt pressed or released.
    Modifiers(iced::keyboard::Modifiers),
    /// The same key press, once we know whether a text box has focus.
    Shortcut(iced::keyboard::Key, iced::keyboard::Modifiers, bool),
    Escape,
    /// What a background task for the open repo reports. Dropped if another
    /// repo is open by then; see [`App::repo`].
    ForRepo(u64, Box<Message>),
    ClearMessages,
    ToggleMenu,
    CloseMenu,
    /// Opening repositories: the launcher's input, browsing and cloning, recent repos.
    Launcher(LauncherMsg),
    /// Looking around a repo: tabs, files, commits, and a browsed repo's branches.
    Browse(BrowseMsg),
    /// Working in a repo on disk: staging, committing, branches, stashes, syncing, discard and undo.
    Local(LocalMsg),
    /// Pull/merge requests: listing, reviewing, creating, and acting on them.
    Prs(PrMsg),
    /// Settings: appearance (themes, code colours) and accounts (sign-in, tokens).
    Settings(SettingsMsg),
    /// The Your repositories screen.
    MyRepos(MyReposMsg),
}

impl App {
    /// The app with nothing open, using these accounts and saved state.
    fn new(accounts: AccountStore, state: state::AppState) -> Self {
        Self {
            url_input: String::new(),
            clone_dir: DEFAULT_CLONE_DIR.to_string(),
            launcher_open: false,
            menu_open: false,
            modifiers: iced::keyboard::Modifiers::empty(),
            settings_tab: settings::SettingsTab::default(),
            system_mode: iced::theme::Mode::Dark,
            view: View::Empty,
            github: github_client(&accounts),
            sync_ui: SyncUi::new(LoginSync::beside(&accounts)),
            accounts,
            accounts_ui: None,
            commit_summary: String::new(),
            commit_body: text_editor::Content::new(),
            branch_ui: BranchUi::Idle,
            amend: false,
            undo: None,
            prs: PrPanel::default(),
            repo: 0,
            state,
            my_repos: my_repos::MyRepos::default(),
            busy: None,
            switching_repo: false,
            notice: None,
            error: None,
        }
    }

    fn boot() -> (Self, Task<Message>) {
        let accounts = AccountStore::load(AccountStore::default_path());
        sync_git_credentials(&accounts);
        let mut app = Self::new(
            accounts,
            state::AppState::load(state::AppState::default_path()),
        );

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
        app.apply_theme();
        let system_theme = iced::system::theme().map(|v| SettingsMsg::SystemTheme(v).into());
        let logins = app.sync_logins();
        (app, Task::batch([task, system_theme, logins]))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenWeb(url) => {
                // Links can come from a forge's data: only ever web pages.
                let web = ["https://", "http://"].iter().any(|p| {
                    url.get(..p.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(p))
                });
                if !web {
                    self.error = Some(format!("Not a web address: {url}"));
                } else if let Err(e) = open_external(&url) {
                    self.error = Some(format!("Couldn't open a browser: {e}"));
                }
            }
            Message::Key(key, modifiers) => {
                // Single-line boxes leave keys like ↑/↓ unused, so for the
                // plain-key shortcuts ask first whether a box has focus.
                // Everything else (Esc, Ctrl+…) resolves straight away.
                if shortcuts::needs_focus_check(&key, modifiers) {
                    use iced::advanced::widget::{operate, operation::focusable};
                    return operate(focusable::count()).map(move |count| {
                        Message::Shortcut(key.clone(), modifiers, count.focused.is_some())
                    });
                }
                return self.update(Message::Shortcut(key, modifiers, false));
            }
            Message::Modifiers(modifiers) => self.modifiers = modifiers,
            Message::Shortcut(key, modifiers, typing) => {
                if let Some(message) = shortcuts::resolve(self, &key, modifiers, typing) {
                    return self.update(message);
                }
            }
            Message::Escape => {
                if self.menu_open {
                    self.menu_open = false;
                } else if self.launcher_open {
                    self.launcher_open = false;
                } else if self.my_repos.visible {
                    self.my_repos.visible = false;
                } else if self.accounts_ui.is_some() {
                    self.accounts_ui = None;
                }
            }
            Message::ClearMessages => self.clear_messages(),
            Message::ToggleMenu => self.menu_open = !self.menu_open,
            Message::CloseMenu => self.menu_open = false,
            Message::Launcher(msg) => return self.update_launcher(msg),
            Message::ForRepo(repo, message) => {
                if repo == self.repo {
                    return self.update(*message);
                }
                // Something sent from the other repo: don't hide a failure.
                if let Message::Prs(
                    PrMsg::ReviewSent(n, _, Err(e)) | PrMsg::InlineSent(n, Err(e)),
                ) = *message
                {
                    self.error = Some(format!(
                        "Your comment on {n} in the repository you left wasn't sent: {e}"
                    ));
                }
            }
            Message::Browse(msg) => {
                let task = self.update_browse(msg);
                return self.for_repo(task);
            }
            Message::Local(msg) => {
                let task = self.update_local(msg);
                return self.for_repo(task);
            }
            Message::Prs(msg) => {
                let task = self.update_prs(msg);
                return self.for_repo(task);
            }
            Message::Settings(msg) => return self.update_settings(msg),
            Message::MyRepos(msg) => return self.update_my_repos(msg),
        }
        Task::none()
    }

    /// Marks what `task` reports as being about the repo open now.
    fn for_repo(&self, task: Task<Message>) -> Task<Message> {
        let repo = self.repo;
        task.map(move |m| Message::ForRepo(repo, Box::new(m)))
    }

    fn clear_messages(&mut self) {
        self.notice = None;
        self.error = None;
        self.undo = None;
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

    /// The bar at the bottom: what's running, the last result or error.
    fn status_bar(&self) -> Element<'_, Message> {
        use contrast::Tone;
        // Each message's colour, made readable on the bar in any theme.
        let on_bar = |tone| contrast::style(tone, contrast::status_bar);
        let mut bar = row![].spacing(12).align_y(iced::Center);
        match (self.busy, &self.error, &self.notice) {
            (Some(label), _, _) => {
                bar = bar.push(text(label).size(13).style(on_bar(Tone::Primary)))
            }
            (None, None, None) => {
                bar = bar.push(text("Ready").size(13).style(on_bar(Tone::Secondary)));
            }
            _ => {}
        }
        if self.busy.is_none() {
            if let Some(error) = &self.error {
                bar = bar.push(text(error).size(13).style(on_bar(Tone::Danger)));
            } else if let Some(notice) = &self.notice {
                bar = bar.push(text(notice).size(13).style(on_bar(Tone::Success)));
            }
        }
        if let (None, Some(_)) = (self.busy, self.undo) {
            bar = bar.push(
                button(text("Undo").size(12))
                    .style(button::secondary)
                    .padding([2, 10])
                    .on_press(Message::Local(LocalMsg::Undo)),
            );
        }
        let dismiss = (self.busy.is_none() && (self.error.is_some() || self.notice.is_some()))
            .then(|| {
                button(text("✕").size(12))
                    .style(button::text)
                    .padding([2, 8])
                    .on_press(Message::ClearMessages)
            });
        container(row![bar.width(Fill)].push(dismiss).align_y(iced::Center))
            .padding([4, 16])
            .width(Fill)
            .style(|theme: &iced::Theme| container::Style {
                background: Some(contrast::status_bar(theme).into()),
                ..container::Style::default()
            })
            .into()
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
        let keys = iced::keyboard::listen().filter_map(|event| match event {
            iced::keyboard::Event::KeyPressed { key, modifiers, .. } => {
                Some(Message::Key(key, modifiers))
            }
            iced::keyboard::Event::ModifiersChanged(modifiers) => {
                Some(Message::Modifiers(modifiers))
            }
            _ => None,
        });
        let system_theme =
            iced::system::theme_changes().map(|v| SettingsMsg::SystemTheme(v).into());
        // While the open PR's CI is still running, look again every 15 s.
        let checks = if self.prs.checks_pending() {
            iced::Subscription::run(checks_poll)
        } else {
            iced::Subscription::none()
        };
        iced::Subscription::batch([watcher, renewal, keys, system_theme, checks])
    }

    fn view(&self) -> Element<'_, Message> {
        let idle = self.busy.is_none();

        // Settings, or a nudge to sign in when there are no accounts yet.
        let signed_out = self.accounts.accounts().is_empty();
        let accounts = button(text(if signed_out { "Sign in" } else { "Settings" }).size(14))
            .style(button::text)
            .on_press(if signed_out {
                Message::Settings(SettingsMsg::ShowAccounts)
            } else {
                Message::Settings(SettingsMsg::ShowSettings)
            })
            .padding([6, 10]);

        let top: Element<'_, Message> = match &self.view {
            View::Local(repo) => row![
                repo_switcher(repo.name()),
                repo.toolbar(idle),
                accounts,
                button(text("⋯").size(16))
                    .style(if self.menu_open {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .padding([4, 12])
                    .on_press(Message::ToggleMenu),
            ]
            .spacing(8)
            .align_y(iced::Center)
            .into(),
            View::Remote(repo) => row![repo_switcher(repo.title()), repo.toolbar(idle), accounts]
                .spacing(8)
                .align_y(iced::Center)
                .into(),
            View::Empty => row![
                text("Mergewell").size(18).font(bold()).width(Fill),
                accounts
            ]
            .align_y(iced::Center)
            .into(),
        };
        let top = container(top).padding([8, 16]).width(Fill);

        let body: Element<'_, Message> =
            if let (Some(label), true) = (self.busy, self.switching_repo) {
                // While another repo loads, its label replaces the old repo.
                container(text(label).size(18).style(text::primary))
                    .center(Fill)
                    .into()
            } else if let Some(ui) = &self.accounts_ui {
                settings::view(
                    self.settings_tab,
                    ui.view(self.accounts.accounts(), &self.sync_ui),
                    self.state.theme.as_deref(),
                    self.state.code_theme.as_deref(),
                    &self.theme(),
                )
            } else if self.my_repos.visible {
                let clone_dir = PathBuf::from(expand_home(&self.clone_dir));
                self.my_repos.view(idle, &clone_dir)
            } else {
                match &self.view {
                    View::Local(repo) => repo.view(
                        idle,
                        CommitDraft {
                            summary: &self.commit_summary,
                            body: &self.commit_body,
                            branch_ui: &self.branch_ui,
                            prs: &self.prs,
                            amend: self.amend,
                        },
                    ),
                    View::Remote(repo) => repo.view(idle, &self.prs),
                    View::Empty => container(self.launcher_view(idle)).center(Fill).into(),
                }
            };

        let mut body: Element<'_, Message> = container(body).padding([12, 16]).height(Fill).into();
        if let (true, View::Local(repo)) = (self.menu_open, &self.view) {
            // The menu hangs under the ⋯ button; a click anywhere else closes it.
            body = iced::widget::stack![
                body,
                iced::widget::mouse_area(container(column![]).width(Fill).height(Fill))
                    .on_press(Message::CloseMenu),
                container(menu_card(repo.menu_actions(idle, &self.branch_ui)))
                    .align_right(Fill)
                    .padding(iced::Padding::ZERO.right(16)),
            ]
            .into();
        }

        let page: Element<'_, Message> = column![
            top,
            iced::widget::rule::horizontal(1),
            body,
            self.status_bar(),
        ]
        .into();

        if self.launcher_open && !matches!(self.view, View::Empty) {
            modal(page, self.launcher_view(idle))
        } else {
            page
        }
    }
}

/// The open repo's name at the top left; opens the launcher.
fn repo_switcher<'a>(name: String) -> Element<'a, Message> {
    button(
        row![
            text(name)
                .size(16)
                .font(bold())
                .wrapping(text::Wrapping::None),
            text("▾").size(12).style(text::secondary),
        ]
        .spacing(6)
        .align_y(iced::Center),
    )
    .style(button::text)
    .padding([6, 8])
    .on_press(Message::Launcher(LauncherMsg::ShowLauncher))
    .into()
}

/// The ⋯ menu's items, as a card that drops below the top bar's right end.
fn menu_card<'a>(actions: Vec<(RepoAction, bool)>) -> Element<'a, Message> {
    let items = column(actions.into_iter().map(|(action, enabled)| {
        button(text(action.to_string()).size(14))
            .style(button::text)
            .width(Fill)
            .padding([7, 14])
            .on_press_maybe(enabled.then(|| Message::Local(LocalMsg::RepoMenu(action))))
            .into()
    }))
    .spacing(2);
    container(items)
        .width(Length::Fixed(200.0))
        .padding(6)
        .style(|theme: &iced::Theme| {
            let palette = theme.extended_palette();
            container::Style {
                background: Some(palette.background.weak.color.into()),
                border: iced::Border {
                    color: palette.background.strong.color,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                shadow: iced::Shadow {
                    color: iced::Color {
                        a: 0.4,
                        ..iced::Color::BLACK
                    },
                    offset: iced::Vector::new(0.0, 4.0),
                    blur_radius: 12.0,
                },
                ..container::Style::default()
            }
        })
        .into()
}

/// `card` centred over `base`, which is dimmed; clicking outside closes it.
fn modal<'a>(base: Element<'a, Message>, card: Element<'a, Message>) -> Element<'a, Message> {
    use iced::widget::{center, mouse_area, opaque, stack};
    stack![
        base,
        opaque(
            mouse_area(center(opaque(card)).style(|_| {
                container::Style {
                    background: Some(
                        iced::Color {
                            a: 0.6,
                            ..iced::Color::BLACK
                        }
                        .into(),
                    ),
                    ..container::Style::default()
                }
            }))
            .on_press(Message::Launcher(LauncherMsg::HideLauncher))
        )
    ]
    .into()
}

/// Opens a URL or folder with the desktop's default app (`xdg-open` on
/// Linux, `open` on macOS, the shell on Windows), without waiting for it.
pub(crate) fn open_external(target: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    open::that_detached(target)
}

pub(crate) fn bold() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..Font::DEFAULT
    }
}

/// Runs blocking work (Git subprocesses, HTTP) on a thread and resolves when
/// done. The work starts when the future is first polled, so a task that's
/// never run (as in the headless tests) does nothing.
async fn in_background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.await.expect("background task panicked")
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

/// A tick every 15 seconds, for rechecking CI that's still running.
fn checks_poll() -> impl iced::futures::Stream<Item = Message> {
    use iced::futures::SinkExt;
    iced::stream::channel(
        1,
        async |mut output: iced::futures::channel::mpsc::Sender<Message>| {
            loop {
                in_background(|| std::thread::sleep(std::time::Duration::from_secs(15))).await;
                if output.send(Message::Prs(PrMsg::ChecksTick)).await.is_err() {
                    break;
                }
            }
        },
    )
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
                if refreshed
                    && output
                        .send(Message::Settings(SettingsMsg::TokensRefreshed))
                        .await
                        .is_err()
                {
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
    use super::{VERSION, cli_answer, same_repository, window_icon};

    #[test]
    fn answers_help_and_version_without_opening() {
        assert_eq!(cli_answer(Some("--version")), Some(Ok(VERSION.into())));
        assert_eq!(cli_answer(Some("-V")), Some(Ok(VERSION.into())));
        assert!(matches!(cli_answer(Some("--help")), Some(Ok(u)) if u.starts_with("Usage")));
        assert!(matches!(cli_answer(Some("--nope")), Some(Err(e)) if e.contains("--nope")));
        for opens in [None, Some("."), Some("/a/repo"), Some("github.com/o/r")] {
            assert_eq!(cli_answer(opens), None, "{opens:?}");
        }
    }

    #[test]
    fn the_embedded_icon_loads() {
        assert!(window_icon().is_some());
    }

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
