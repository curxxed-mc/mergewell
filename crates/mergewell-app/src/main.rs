//! Mergewell: a lightweight Git client for GitHub, GitLab and Codeberg.

use std::path::PathBuf;

use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Element, Fill, Font, Length, Task};
use mergewell_core::{ChangeKind, FileChange, Repository};
use mergewell_forge::RepoRef;

fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title("Mergewell")
        .window_size((900.0, 640.0))
        .run()
}

struct App {
    path_input: String,
    repo: Option<OpenRepo>,
    error: Option<String>,
}

struct OpenRepo {
    workdir: PathBuf,
    branch: Option<String>,
    forge: Option<RepoRef>,
    remote_url: Option<String>,
    changes: Vec<FileChange>,
}

#[derive(Debug, Clone)]
enum Message {
    PathChanged(String),
    Open,
    Refresh,
}

impl App {
    fn boot() -> Self {
        // Open the path given on the command line, or the current directory.
        let start = std::env::args_os()
            .nth(1)
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();

        let mut app = Self {
            path_input: start.display().to_string(),
            repo: None,
            error: None,
        };
        app.open(start, false);
        app
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::PathChanged(value) => self.path_input = value,
            Message::Open => self.open(PathBuf::from(expand_home(&self.path_input)), true),
            Message::Refresh => {
                if let Some(workdir) = self.repo.as_ref().map(|r| r.workdir.clone()) {
                    self.open(workdir, true);
                }
            }
        }
        Task::none()
    }

    /// Loads a repository. `report_errors` is false at startup so launching
    /// outside a repo shows the empty state rather than an error.
    fn open(&mut self, path: PathBuf, report_errors: bool) {
        match load(&path) {
            Ok(repo) => {
                self.path_input = repo.workdir.display().to_string();
                self.repo = Some(repo);
                self.error = None;
            }
            Err(e) => {
                if report_errors {
                    self.error = Some(e.to_string());
                }
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let open_bar = row![
            text_input("Path to a Git repository", &self.path_input)
                .on_input(Message::PathChanged)
                .on_submit(Message::Open)
                .padding(8),
            button("Open").on_press(Message::Open).padding([8, 16]),
            button("Refresh")
                .on_press_maybe(self.repo.as_ref().map(|_| Message::Refresh))
                .padding([8, 16]),
        ]
        .spacing(8);

        let mut content = column![open_bar].spacing(16).padding(16);

        if let Some(error) = &self.error {
            content = content.push(text(error).style(text::danger));
        }

        content = content.push(match &self.repo {
            Some(repo) => repo_view(repo),
            None => container(text("Open a repository to see its changes.").size(16))
                .center(Fill)
                .into(),
        });

        content.into()
    }
}

fn load(path: &std::path::Path) -> mergewell_core::Result<OpenRepo> {
    let repo = Repository::discover(path)?;
    let remote_url = repo.primary_remote().map(|r| r.url);
    Ok(OpenRepo {
        workdir: repo.workdir().to_path_buf(),
        branch: repo.current_branch(),
        forge: remote_url.as_deref().and_then(mergewell_forge::detect),
        remote_url,
        changes: repo.status()?,
    })
}

fn repo_view(repo: &OpenRepo) -> Element<'_, Message> {
    let name = repo
        .workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo.workdir.display().to_string());

    let branch = repo.branch.as_deref().unwrap_or("detached HEAD");

    let forge_line = match (&repo.forge, &repo.remote_url) {
        (Some(f), _) => format!("{} · {} ({})", f.kind, f.full_name(), f.host),
        (None, Some(url)) => format!("Remote: {url} (unrecognised host)"),
        (None, None) => "No remote".to_string(),
    };

    let header = column![
        text(name).size(24).font(Font {
            weight: iced::font::Weight::Bold,
            ..Font::DEFAULT
        }),
        text(format!("Branch: {branch}")).size(14),
        text(forge_line).size(14),
    ]
    .spacing(4);

    let changes: Element<'_, Message> = if repo.changes.is_empty() {
        text("No changes. Working tree is clean.").into()
    } else {
        let rows = repo.changes.iter().map(|change| {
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
    };

    column![
        header,
        text(format!("{} changed file(s)", repo.changes.len())).size(16),
        changes,
    ]
    .spacing(12)
    .into()
}

fn kind_style(kind: ChangeKind) -> fn(&iced::Theme) -> text::Style {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => text::success,
        ChangeKind::Deleted | ChangeKind::Conflicted => text::danger,
        _ => text::default,
    }
}

fn expand_home(input: &str) -> String {
    match (input.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.to_string_lossy())
        }
        _ => input.to_string(),
    }
}
