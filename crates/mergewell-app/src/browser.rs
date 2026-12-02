//! The Files and Commits views, shared by repos on disk and repos browsed
//! on a forge. Where the data comes from is up to the caller.

use iced::widget::{Space, button, column, container, row, rule, scrollable, text};
use iced::{Element, Fill, Font, Length};
use mergewell_core::BlameLine;
use mergewell_forge::{CommitSummary, EntryKind, FileContent, LanguageShare, RepoRef, Tree};

use crate::commit::CommitView;
use crate::highlight;
use crate::history_view::BlameView;
use crate::{BrowseMsg, LocalMsg};
use crate::{Message, bold};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Uncommitted changes (local repos only).
    Changes,
    Files,
    Commits,
    /// Stashed changes from any branch (local repos only).
    Stashes,
    /// Open pull/merge requests on the forge.
    PullRequests,
}

#[derive(Debug, Clone)]
pub struct Browser {
    tree: Tree,
    commits: Vec<CommitSummary>,
    readme: Option<String>,
    dir: String,
    /// The open file and its content once loaded.
    file: Option<(String, Option<FileContent>)>,
    /// Syntax-coloured lines of the open file, if its language is known.
    file_lines: Option<Vec<highlight::Line>>,
    /// The open file blamed, if asked for: the read's number, and `None`
    /// while loading.
    blame: Option<(u64, Option<BlameView>)>,
    readme_lines: Option<Vec<highlight::Line>>,
    languages: Vec<LanguageShare>,
    /// The commit opened from the Commits tab.
    commit: Option<CommitView>,
}

impl Browser {
    pub fn new(tree: Tree, commits: Vec<CommitSummary>, readme: Option<String>) -> Self {
        let readme_lines = readme.as_deref().and_then(|r| {
            let path = tree.readme().map_or("README.md", |e| e.path.as_str());
            highlight::file(path, r)
        });
        Self {
            file_lines: None,
            blame: None,
            readme_lines,
            languages: mergewell_forge::languages::breakdown(&tree),
            tree,
            commits,
            readme,
            dir: String::new(),
            file: None,
            commit: None,
        }
    }

    /// Opens a commit (loading); returns `false` if it's already open.
    pub fn start_commit(&mut self, sha: String) -> bool {
        if self.commit.as_ref().is_some_and(|c| c.sha == sha) {
            return false;
        }
        self.commit = Some(CommitView::loading(sha));
        true
    }

    pub fn commit_loaded(&mut self, sha: &str, detail: mergewell_core::CommitDetail) {
        if let Some(view) = &mut self.commit
            && view.sha == sha
        {
            view.set_detail(detail);
        }
    }

    pub fn close_commit(&mut self) {
        self.commit = None;
    }

    pub fn select_diff_file(&mut self, index: usize) {
        if let Some(view) = &mut self.commit {
            view.select(index);
        }
    }

    /// Uses a forge's own language stats instead of computing them from the
    /// tree (GitLab's tree has no file sizes). Empty keeps the computed ones.
    pub fn with_languages(mut self, languages: Vec<LanguageShare>) -> Self {
        if !languages.is_empty() {
            self.languages = languages;
        }
        self
    }

    pub fn latest_commit_summary(&self) -> Option<String> {
        self.commits.first().map(|c| c.summary.clone())
    }

    pub fn open_dir(&mut self, dir: String) {
        self.dir = dir;
        self.file = None;
        self.file_lines = None;
        self.blame = None;
    }

    /// Marks `path` as open (loading) and returns its size from the tree.
    pub fn start_file(&mut self, path: String) -> Option<Option<u64>> {
        let size = self.tree.get(&path)?.size;
        self.file = Some((path, None));
        self.file_lines = None;
        self.blame = None;
        Some(size)
    }

    pub fn file_loaded(&mut self, path: &str, content: FileContent) {
        if let Some((open, slot)) = &mut self.file
            && open == path
        {
            self.file_lines = match &content {
                FileContent::Text(t) => highlight::file(path, t),
                _ => None,
            };
            *slot = Some(content);
        }
    }

    pub fn close_file(&mut self) {
        self.file = None;
        self.blame = None;
    }

    pub fn commits(&self) -> &[CommitSummary] {
        &self.commits
    }

    /// The open commit, once loaded.
    pub fn open_commit(&self) -> Option<&mergewell_core::CommitDetail> {
        self.commit.as_ref()?.detail()
    }

    pub fn set_on_head(&mut self, on_head: bool) {
        if let Some(commit) = &mut self.commit {
            commit.set_on_head(on_head);
        }
    }

    /// Starts blaming the open file; `id` is the read's number.
    pub fn start_blame(&mut self, id: u64) {
        self.blame = Some((id, None));
    }

    #[cfg(test)]
    pub fn blame_id(&self) -> Option<u64> {
        self.blame.as_ref().map(|(id, _)| *id)
    }

    pub fn close_blame(&mut self) {
        self.blame = None;
    }

    /// Takes a finished blame (`None`: it failed), unless it isn't the one
    /// being waited for any more. Returns whether it was.
    pub fn blame_loaded(&mut self, id: u64, path: &str, lines: Option<Vec<BlameLine>>) -> bool {
        let ours = matches!(self.blame, Some((waiting, None)) if waiting == id);
        if ours {
            self.blame = lines.map(|l| (id, Some(BlameView::new(path, l))));
        }
        ours
    }

    /// Keeps the folder and open file from `old` when they still exist,
    /// so a refresh doesn't throw away where the user was.
    pub fn keep_position(&mut self, old: &Browser) {
        if old.dir.is_empty() || self.tree.get(&old.dir).is_some() {
            self.dir = old.dir.clone();
        }
        self.commit = old.commit.clone();
    }

    /// GitHub-style language bar with a legend; empty if there's no code.
    pub fn languages_view(&self) -> Element<'_, Message> {
        if self.languages.is_empty() {
            return column![].into();
        }
        let color =
            |rgb: u32| iced::Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
        let bar = row(self.languages.iter().map(|l| {
            let c = color(l.color);
            container(column![])
                .height(8)
                .width(Length::FillPortion(
                    ((l.percent * 10.0).round() as u16).max(1),
                ))
                .style(move |_| container::Style {
                    background: Some(c.into()),
                    ..container::Style::default()
                })
                .into()
        }))
        .spacing(2)
        .width(Fill);
        let legend = row(self.languages.iter().map(|l| {
            row![
                text("●").size(13).color(color(l.color)),
                text(l.name.as_str()).size(13),
                text(format!("{:.1}%", l.percent))
                    .size(12)
                    .style(text::secondary),
            ]
            .spacing(4)
            .align_y(iced::Center)
            .into()
        }))
        .spacing(12)
        .wrap();
        column![bar, legend].spacing(8).into()
    }

    /// The file list (or an open file). At the top level, an About column
    /// on the right shows `description` and the language breakdown.
    /// `on_disk` adds a file's history and blame.
    pub fn files_view<'a>(
        &'a self,
        description: Option<&'a str>,
        on_disk: bool,
    ) -> Element<'a, Message> {
        let crumbs = breadcrumbs(&self.dir, self.file.as_ref().map(|(p, _)| p.as_str()));

        if let Some((path, file)) = &self.file {
            let body: Element<'_, Message> = match file {
                _ if matches!(self.blame, Some((_, None))) => text("Reading blame…").into(),
                Some(FileContent::Text(_)) if matches!(self.blame, Some((_, Some(_)))) => {
                    match &self.blame {
                        Some((_, Some(blame))) => blame.view(),
                        _ => text("").into(),
                    }
                }
                None => text("Loading file…").into(),
                Some(FileContent::Text(t)) => {
                    let body: Element<'_, Message> = match &self.file_lines {
                        Some(lines) => highlight::block(lines),
                        None => text(t)
                            .font(Font::MONOSPACE)
                            .size(13)
                            .color(highlight::default_color())
                            .into(),
                    };
                    scrollable(container(body).padding(8))
                        .height(Fill)
                        .width(Fill)
                        .into()
                }
                Some(FileContent::Binary) => text("Binary file, not shown.").into(),
                Some(FileContent::TooLarge(n)) => {
                    text(format!("Too large to preview ({}).", human_size(*n))).into()
                }
            };
            let mut bar = row![
                button("← Back")
                    .on_press(Message::Browse(BrowseMsg::CloseFile))
                    .padding([4, 10]),
                container(crumbs).width(Fill),
            ]
            .spacing(10)
            .align_y(iced::Center);
            if on_disk {
                let small = |label, msg: LocalMsg| {
                    button(text(label).size(13))
                        .style(button::secondary)
                        .padding([5, 10])
                        .on_press(msg.into())
                };
                bar = bar.push(small("History", LocalMsg::FileHistory(path.clone())));
                if self.blame.is_some() {
                    bar = bar.push(small("Hide blame", LocalMsg::BlameClose));
                } else if matches!(file, Some(FileContent::Text(_))) {
                    bar = bar.push(small("Blame", LocalMsg::Blame(path.clone())));
                }
            }
            return column![bar, body].spacing(10).into();
        }

        let mut list = column![].spacing(2);
        if !self.dir.is_empty() {
            let parent = self.dir.rsplit_once('/').map_or("", |(p, _)| p).to_string();
            list = list.push(entry_button(
                "..",
                "",
                Message::Browse(BrowseMsg::OpenDir(parent)),
            ));
        }
        for e in self.tree.children(&self.dir) {
            let (label, size, msg) = match e.kind {
                EntryKind::Dir => (
                    format!("{}/", e.name()),
                    String::new(),
                    Message::Browse(BrowseMsg::OpenDir(e.path.clone())),
                ),
                EntryKind::File => (
                    e.name().to_string(),
                    e.size.map(human_size).unwrap_or_default(),
                    Message::Browse(BrowseMsg::OpenFile(e.path.clone())),
                ),
                EntryKind::Submodule => {
                    list = list.push(
                        row![text(format!("{} (submodule)", e.name())).size(14)].padding([4, 8]),
                    );
                    continue;
                }
            };
            list = list.push(entry_button(label, size, msg));
        }

        let mut col = column![crumbs, list].spacing(10);
        if self.tree.truncated {
            col = col.push(
                text("This repository is very large; some files aren't listed.")
                    .size(12)
                    .style(text::warning),
            );
        }
        if self.dir.is_empty()
            && let Some(readme) = &self.readme
        {
            let body: Element<'_, Message> = match &self.readme_lines {
                Some(lines) => highlight::block(lines),
                None => text(readme)
                    .font(Font::MONOSPACE)
                    .size(13)
                    .color(highlight::default_color())
                    .into(),
            };
            col = col.push(text("README").size(16).font(bold())).push(
                container(body)
                    .padding(12)
                    .style(container::rounded_box)
                    .width(Fill),
            );
        }
        let list: Element<'a, Message> = scrollable(col).height(Fill).width(Fill).into();
        match self.about_view(description) {
            Some(about) if self.dir.is_empty() => row![list, about].spacing(20).into(),
            _ => list,
        }
    }

    /// Description, languages and size, beside the top-level file list.
    fn about_view<'a>(&'a self, description: Option<&'a str>) -> Option<Element<'a, Message>> {
        if description.is_none() && self.languages.is_empty() {
            return None;
        }
        let mut col = column![text("About").size(15).font(bold())].spacing(10);
        if let Some(desc) = description {
            col = col.push(text(desc).size(13));
        }
        col = col.push(self.languages_view());
        col = col.push(
            text(format!("{} files", self.tree.len()))
                .size(12)
                .style(text::secondary),
        );
        Some(
            scrollable(col)
                .width(Length::Fixed(240.0))
                .height(Fill)
                .into(),
        )
    }

    /// The commit list, or the open commit.
    pub fn commits_view<'a>(&'a self, extras: CommitsExtras<'a>) -> Element<'a, Message> {
        let web = |sha: &str| extras.links.as_ref().and_then(|l| l.url(sha));
        if let Some(commit) = &self.commit {
            return commit.view(web(&commit.sha), extras.actions);
        }
        let commits = extras.results.unwrap_or(&self.commits);
        let list: Element<'a, Message> = if commits.is_empty() {
            column![text(if extras.results.is_some() {
                "No commits match."
            } else {
                "No commits yet."
            })]
            .push(extras.footer)
            .spacing(8)
            .into()
        } else {
            let rows = commits.iter().map(|c| {
                let mut what = column![text(&c.summary).size(14)].spacing(1);
                if !c.coauthors.is_empty() {
                    let names: Vec<&str> = c.coauthors.iter().map(|p| p.name.as_str()).collect();
                    what = what.push(
                        text(format!("with {}", names.join(", ")))
                            .size(11)
                            .style(text::secondary),
                    );
                }
                let open = button(
                    row![
                        text(c.sha.get(..7).unwrap_or(&c.sha).to_string())
                            .font(Font::MONOSPACE)
                            .size(13)
                            .width(Length::Fixed(70.0)),
                        what.width(Fill),
                        container(column![
                            text(&c.author).size(13).style(text::secondary),
                            text(&c.email)
                                .size(11)
                                .style(text::secondary)
                                .wrapping(text::Wrapping::WordOrGlyph),
                        ])
                        .width(Length::Fixed(270.0)),
                        text(&c.date)
                            .size(13)
                            .style(text::secondary)
                            .width(Length::Fixed(90.0)),
                    ]
                    .spacing(10)
                    .align_y(iced::Center),
                )
                .style(button::text)
                .width(Fill)
                .padding([4, 8])
                .on_press(Message::Browse(BrowseMsg::OpenCommit(c.sha.clone())));
                let mut line = row![open].align_y(iced::Center);
                if extras.links.is_some() {
                    // Room is kept when there's no page, so columns line up.
                    let link = web(&c.sha).map(|url| {
                        button(text("Web").size(12))
                            .style(button::text)
                            .padding([4, 8])
                            .on_press(Message::OpenWeb(url))
                    });
                    line = line.push(container(column![].push(link)).width(Length::Fixed(46.0)));
                }
                line.into()
            });
            scrollable(column(rows).spacing(2).push(extras.footer))
                .spacing(4)
                .height(Fill)
                .into()
        };
        column![].push(extras.header).push(list).spacing(10).into()
    }
}

/// What the Commits tab shows around the list, besides the commits.
#[derive(Default)]
pub struct CommitsExtras<'a> {
    pub links: Option<CommitLinks<'a>>,
    pub header: Option<Element<'a, Message>>,
    /// Instead of the latest commits.
    pub results: Option<&'a [CommitSummary]>,
    pub footer: Option<Element<'a, Message>>,
    /// For the open commit.
    pub actions: Option<Element<'a, Message>>,
}

/// Pages for commits on their forge.
pub struct CommitLinks<'a> {
    pub forge: &'a RepoRef,
    /// Commits it doesn't have yet.
    pub unpushed: Option<&'a std::collections::HashSet<String>>,
}

impl CommitLinks<'_> {
    fn url(&self, sha: &str) -> Option<String> {
        (!self.unpushed.is_some_and(|u| u.contains(sha))).then(|| self.forge.commit_url(sha))
    }
}

/// A repo view tab.
pub fn tab_button<'a>(
    label: impl text::IntoFragment<'a>,
    tab: Tab,
    active: Tab,
) -> Element<'a, Message> {
    flat_tab(
        label,
        tab == active,
        Message::Browse(BrowseMsg::TabSelected(tab)),
    )
}

/// A flat tab: plain text, with the active one coloured and underlined.
pub fn flat_tab<'a>(
    label: impl text::IntoFragment<'a>,
    is_active: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let label = button(text(label).size(14))
        .style(move |theme: &iced::Theme, status| {
            let mut style = button::text(theme, status);
            if is_active {
                style.text_color = theme.palette().primary;
            }
            style
        })
        .on_press(on_press)
        .padding([4, 10]);
    let underline = container(column![])
        .height(2)
        .width(Fill)
        .style(move |theme: &iced::Theme| container::Style {
            background: is_active.then(|| theme.palette().primary.into()),
            ..container::Style::default()
        });
    column![label, underline].width(Length::Shrink).into()
}

/// The tabs on the left and a short muted summary on the right, over a
/// thin line.
pub fn tab_strip<'a>(tabs: Vec<Element<'a, Message>>, meta: String) -> Element<'a, Message> {
    column![
        row![
            row(tabs).spacing(2),
            Space::new().width(Fill),
            text(meta)
                .size(12)
                .style(text::secondary)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(12)
        .align_y(iced::Center),
        rule::horizontal(1),
    ]
    .into()
}

fn entry_button<'a>(
    label: impl text::IntoFragment<'a>,
    size: impl text::IntoFragment<'a>,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            text(label).size(14).width(Fill),
            text(size).size(12).style(text::secondary),
        ]
        .align_y(iced::Center),
    )
    .style(button::text)
    .width(Fill)
    .padding([4, 8])
    .on_press(msg)
    .into()
}

fn breadcrumbs<'a>(dir: &str, file: Option<&str>) -> Element<'a, Message> {
    let mut crumbs = row![
        button(text("root").size(14))
            .style(button::text)
            .padding([2, 6])
            .on_press(Message::Browse(BrowseMsg::OpenDir(String::new())))
    ]
    .spacing(2)
    .align_y(iced::Center);
    let mut acc = String::new();
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        crumbs = crumbs.push(text("/").size(14)).push(
            button(text(part.to_string()).size(14))
                .style(button::text)
                .padding([2, 6])
                .on_press(Message::Browse(BrowseMsg::OpenDir(acc.clone()))),
        );
    }
    if let Some(file) = file {
        let name = file.rsplit('/').next().unwrap_or(file).to_string();
        crumbs = crumbs
            .push(text("/").size(14))
            .push(text(name).size(14).font(bold()));
    }
    crumbs.into()
}

pub fn human_size(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}
