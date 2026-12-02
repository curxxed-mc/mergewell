//! Looking through a repo on disk's history: search, other branches, one
//! file's history, and blame.

use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_input};
use iced::{Element, Fill, Font, Length};
use mergewell_core::{BlameLine, CommitInfo, HistoryFilter};
use mergewell_forge::CommitSummary;

use crate::{BrowseMsg, LocalMsg, Message, highlight};

/// Commits read at a time.
pub const PAGE: usize = 50;

/// Lines of a blamed file shown, to keep big ones responsive.
const MAX_BLAME_LINES: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchKind {
    #[default]
    Message,
    Author,
    Path,
}

impl std::fmt::Display for SearchKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SearchKind::Message => "Message",
            SearchKind::Author => "Author",
            SearchKind::Path => "File path",
        })
    }
}

/// Whose history: the current branch, or another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChoice(pub Option<String>);

impl std::fmt::Display for BranchChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.as_deref().unwrap_or("This branch"))
    }
}

/// A number for each background read, so a late answer to an earlier one
/// is told apart.
pub fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Which commits to read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryRequest {
    /// As the branch picker names it; the current one if `None`.
    pub branch: Option<String>,
    pub filter: Option<HistoryFilter>,
    pub skip: usize,
    pub id: u64,
}

/// The Commits tab's search and what it found.
#[derive(Debug, Clone, Default)]
pub struct HistoryPanel {
    text: String,
    kind: SearchKind,
    branch: Option<String>,
    /// One file's history instead of a search.
    file: Option<String>,
    /// `None`: just the current branch's latest commits.
    results: Option<Vec<CommitSummary>>,
    /// There may be more after `results`.
    more: bool,
    /// What's being read.
    pending: Option<HistoryRequest>,
    /// What `results` are for.
    shown: HistoryRequest,
}

pub fn summary(c: CommitInfo) -> CommitSummary {
    CommitSummary {
        sha: c.sha,
        summary: c.summary,
        author: c.author,
        email: c.email,
        coauthors: c.coauthors,
        date: c.date,
    }
}

impl HistoryPanel {
    pub fn set_text(&mut self, text: String) {
        self.text = text;
    }

    pub fn set_kind(&mut self, kind: SearchKind) {
        self.kind = kind;
    }

    pub fn set_branch(&mut self, branch: Option<String>) {
        self.branch = branch;
    }

    /// Shows one file's history.
    pub fn set_file(&mut self, path: String) {
        self.file = Some(path);
        self.text.clear();
        self.branch = None;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn results(&self) -> Option<&[CommitSummary]> {
        self.results.as_deref()
    }

    /// What's typed and picked, as a request for its first page.
    pub fn request(&self) -> HistoryRequest {
        let text = self.text.trim().to_string();
        HistoryRequest {
            branch: self.branch.clone(),
            filter: match (&self.file, text.is_empty(), self.kind) {
                (Some(path), ..) => Some(HistoryFilter::File(path.clone())),
                (_, true, _) => None,
                (_, _, SearchKind::Message) => Some(HistoryFilter::Message(text)),
                (_, _, SearchKind::Author) => Some(HistoryFilter::Author(text)),
                (_, _, SearchKind::Path) => Some(HistoryFilter::Path(text)),
            },
            skip: 0,
            id: 0,
        }
    }

    /// The next page of what's shown; `latest` is the plain list's length.
    pub fn next_page(&self, latest: usize) -> HistoryRequest {
        HistoryRequest {
            skip: self.results.as_ref().map_or(latest, Vec::len),
            ..self.shown.clone()
        }
    }

    /// Remembers that `request` is being read; returns it with its number.
    pub fn start(&mut self, request: HistoryRequest) -> HistoryRequest {
        let request = HistoryRequest {
            id: next_id(),
            ..request
        };
        self.pending = Some(request.clone());
        request
    }

    #[cfg(test)]
    pub fn pending(&self) -> Option<&HistoryRequest> {
        self.pending.as_ref()
    }

    /// Takes what was read, unless something else was asked for since.
    /// Returns whether it did.
    pub fn loaded(
        &mut self,
        request: &HistoryRequest,
        latest: &[CommitSummary],
        found: Vec<CommitInfo>,
    ) -> bool {
        if self.pending.as_ref() != Some(request) {
            return false;
        }
        self.pending = None;
        self.more = found.len() == PAGE;
        let found = found.into_iter().map(summary);
        if request.skip == 0 {
            self.results = Some(found.collect());
        } else {
            self.results
                .get_or_insert_with(|| latest.to_vec())
                .extend(found);
        }
        self.shown = HistoryRequest {
            skip: 0,
            ..request.clone()
        };
        true
    }

    pub fn failed(&mut self, request: &HistoryRequest) -> bool {
        let ours = self.pending.as_ref() == Some(request);
        if ours {
            self.pending = None;
        }
        ours
    }

    /// An unfiltered list, worth reading again after a refresh: its request
    /// and how many commits it has.
    pub fn plain(&self) -> Option<(HistoryRequest, usize)> {
        let results = self.results.as_ref()?;
        self.shown
            .filter
            .is_none()
            .then(|| (self.shown.clone(), results.len()))
    }

    /// Takes `count` commits read again, plus one if there are more.
    pub fn replace(&mut self, mut found: Vec<CommitInfo>, count: usize) {
        self.more = found.len() > count;
        found.truncate(count);
        self.results = Some(found.into_iter().map(summary).collect());
    }

    /// The search row above the list.
    pub fn header<'a>(&'a self, branches: Vec<String>) -> Element<'a, Message> {
        if let Some(path) = &self.file {
            return row![
                text(format!("History of {path}")).size(14).width(Fill),
                button(text("Show all commits").size(13))
                    .style(button::secondary)
                    .padding([5, 10])
                    .on_press(LocalMsg::HistoryClear.into()),
            ]
            .spacing(8)
            .align_y(iced::Center)
            .into();
        }
        let mut choices = vec![BranchChoice(None)];
        choices.extend(branches.into_iter().map(|b| BranchChoice(Some(b))));
        let mut bar = row![
            pick_list(choices, Some(BranchChoice(self.branch.clone())), |b| {
                LocalMsg::HistoryBranch(b).into()
            })
            .text_size(13)
            .padding([5, 10])
            .width(Length::Fixed(180.0)),
            text_input("Search commits", &self.text)
                .on_input(|v| LocalMsg::HistoryText(v).into())
                .on_submit(LocalMsg::HistorySearch.into())
                .size(13)
                .padding(6),
            pick_list(
                [SearchKind::Message, SearchKind::Author, SearchKind::Path],
                Some(self.kind),
                |k| LocalMsg::HistoryKind(k).into()
            )
            .text_size(13)
            .padding([5, 10]),
            button(
                text(if self.pending.is_some() {
                    "Searching…"
                } else {
                    "Search"
                })
                .size(13)
            )
            .padding([5, 10])
            .on_press_maybe(
                self.pending
                    .is_none()
                    .then(|| LocalMsg::HistorySearch.into())
            ),
        ]
        .spacing(8)
        .align_y(iced::Center);
        if self.results.is_some() || !self.text.is_empty() || self.branch.is_some() {
            bar = bar.push(
                button(text("Clear").size(13))
                    .style(button::secondary)
                    .padding([5, 10])
                    .on_press(LocalMsg::HistoryClear.into()),
            );
        }
        bar.into()
    }

    /// Below the list: reading, or a way to see more.
    pub fn footer<'a>(&'a self, latest: usize) -> Option<Element<'a, Message>> {
        if self.pending.is_some() {
            return Some(text("Reading history…").size(13).into());
        }
        let more = match &self.results {
            Some(_) => self.more,
            None => latest == PAGE,
        };
        more.then(|| {
            button(text("Show more").size(13))
                .style(button::secondary)
                .padding([5, 12])
                .on_press(LocalMsg::HistoryMore.into())
                .into()
        })
    }
}

/// A blamed file, ready to show.
#[derive(Debug, Clone)]
pub struct BlameView {
    lines: Vec<BlameLine>,
    colored: Option<Vec<highlight::Line>>,
}

impl BlameView {
    pub fn new(path: &str, lines: Vec<BlameLine>) -> Self {
        let source: String = lines.iter().map(|l| format!("{}\n", l.text)).collect();
        Self {
            colored: highlight::file(path, &source),
            lines,
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let mut col = column![].spacing(0);
        for (i, line) in self.lines.iter().take(MAX_BLAME_LINES).enumerate() {
            // Who and when once per run of lines from the same commit.
            let first = i == 0 || self.lines[i - 1].sha != line.sha;
            let who: Element<'_, Message> = if !first {
                text("").size(11).into()
            } else if line.committed() {
                button(
                    text(format!(
                        "{}  {}  {}",
                        line.sha.get(..7).unwrap_or(&line.sha),
                        line.date,
                        line.author
                    ))
                    .font(Font::MONOSPACE)
                    .size(11)
                    .wrapping(text::Wrapping::None),
                )
                .style(button::text)
                .padding(0)
                .on_press(BrowseMsg::ShowCommit(line.sha.clone()).into())
                .into()
            } else {
                text("Not committed yet")
                    .size(11)
                    .style(text::secondary)
                    .into()
            };
            let code: Element<'_, Message> = match self.colored.as_ref().and_then(|c| c.get(i)) {
                Some(pieces) => iced::widget::rich_text(highlight::spans(pieces))
                    .font(Font::MONOSPACE)
                    .size(13)
                    .width(Fill)
                    .into(),
                None => text(line.text.replace('\t', "    "))
                    .font(Font::MONOSPACE)
                    .size(13)
                    .width(Fill)
                    .color(highlight::default_color())
                    .into(),
            };
            col = col.push(
                row![
                    container(who).width(Length::Fixed(250.0)).clip(true),
                    text((i + 1).to_string())
                        .font(Font::MONOSPACE)
                        .size(12)
                        .style(text::secondary)
                        .width(Length::Fixed(44.0))
                        .align_x(iced::alignment::Horizontal::Right),
                    code,
                ]
                .spacing(10),
            );
        }
        if self.lines.len() > MAX_BLAME_LINES {
            col = col.push(
                text(format!(
                    "… {} more lines not shown.",
                    self.lines.len() - MAX_BLAME_LINES
                ))
                .size(12)
                .style(text::warning),
            );
        }
        scrollable(container(col).padding(8))
            .height(Fill)
            .width(Fill)
            .into()
    }
}
