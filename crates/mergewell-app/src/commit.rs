//! A single commit: message, changed files, and the selected file's diff.

use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Color, Element, Fill, Font, Length};
use mergewell_core::{CommitDetail, DiffLine, DiffStatus, FileDiff, LineKind};

use crate::BrowseMsg;
use crate::highlight;
use crate::{Message, bold};

/// Lines rendered per file before cutting off, to keep huge diffs responsive.
pub(crate) const MAX_DIFF_LINES: usize = 3000;

#[derive(Debug, Clone)]
pub struct CommitView {
    pub sha: String,
    /// `None` while loading.
    detail: Option<CommitDetail>,
    /// Parsed diff lines per file, computed once on load.
    lines: Vec<Vec<DiffLine>>,
    /// Syntax colours per file, filled in when a file is first shown.
    colored: Vec<Option<Option<Vec<highlight::Line>>>>,
    selected: usize,
}

impl CommitView {
    pub fn loading(sha: String) -> Self {
        Self {
            sha,
            detail: None,
            lines: Vec::new(),
            colored: Vec::new(),
            selected: 0,
        }
    }

    pub fn set_detail(&mut self, detail: CommitDetail) {
        self.lines = detail.files.iter().map(FileDiff::lines).collect();
        self.colored = vec![None; detail.files.len()];
        self.detail = Some(detail);
        self.select(0);
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
        // Highlight lazily: big commits only pay for the files you open.
        if let (Some(detail), Some(slot)) = (&self.detail, self.colored.get_mut(index))
            && slot.is_none()
            && let (Some(file), Some(lines)) = (detail.files.get(index), self.lines.get(index))
        {
            *slot = Some(highlight::diff(&file.path, lines));
        }
    }

    pub fn set_on_head(&mut self, on_head: bool) {
        if let Some(detail) = &mut self.detail {
            detail.on_head = Some(on_head);
        }
    }

    pub fn detail(&self) -> Option<&CommitDetail> {
        self.detail.as_ref()
    }

    /// `web` is the commit's page; `actions` go beside it.
    pub fn view<'a>(
        &'a self,
        web: Option<String>,
        actions: Option<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let back = button("← Commits")
            .on_press(Message::Browse(BrowseMsg::CloseCommit))
            .padding([4, 10]);

        let Some(detail) = &self.detail else {
            return column![back, text("Loading commit…")].spacing(10).into();
        };

        let short = detail.sha.get(..7).unwrap_or(&detail.sha);
        let mut meta = format!(
            "{}  ·  {}  ·  {short}",
            person(&detail.author, &detail.email),
            detail.date
        );
        if detail.parents.len() > 1 {
            meta.push_str("  ·  merge (diffed against first parent)");
        }

        let mut head = column![
            row![
                back,
                text(detail.summary()).size(18).font(bold()).width(Fill)
            ]
            .push(actions)
            .push(web.map(|url| {
                button(text("Open on web").size(13))
                    .style(button::secondary)
                    .padding([5, 10])
                    .on_press(Message::OpenWeb(url))
            }))
            .spacing(12)
            .align_y(iced::Center),
            text(meta).size(13).style(text::secondary),
        ]
        .spacing(6);
        let coauthors = detail.coauthors();
        if !coauthors.is_empty() {
            let names: Vec<_> = coauthors
                .iter()
                .map(|p| person(&p.name, &p.email))
                .collect();
            head = head.push(
                text(format!("Co-authored by {}", names.join(", ")))
                    .size(13)
                    .style(text::secondary),
            );
        }
        if !detail.body().is_empty() {
            head = head.push(text(detail.body()).size(14));
        }
        head = head.push(
            row![
                text(format!("{} file(s) changed", detail.files.len())).size(13),
                text(format!("+{}", detail.total_additions()))
                    .size(13)
                    .style(text::success),
                text(format!("−{}", detail.total_deletions()))
                    .size(13)
                    .style(text::danger),
            ]
            .spacing(10),
        );
        if detail.truncated {
            head = head.push(
                text("Large commit: only the first 300 files are listed.")
                    .size(12)
                    .style(text::warning),
            );
        }

        if detail.files.is_empty() {
            return column![head, text("No file changes.")].spacing(12).into();
        }

        let files = detail.files.iter().enumerate().map(|(i, f)| {
            let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
            let dir = f
                .path
                .rsplit_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_default();
            let label = column![
                row![
                    text(f.status.letter().to_string())
                        .font(Font::MONOSPACE)
                        .size(13)
                        .style(status_style(f.status)),
                    text(name).size(13).width(Fill),
                ]
                .spacing(6),
                row![
                    text(dir).size(11).style(text::secondary).width(Fill),
                    text(format!("+{}", f.additions))
                        .size(11)
                        .style(text::success),
                    text(format!("−{}", f.deletions))
                        .size(11)
                        .style(text::danger),
                ]
                .spacing(6),
            ]
            .spacing(2);
            button(label)
                .style(if i == self.selected {
                    button::secondary
                } else {
                    button::text
                })
                .width(Fill)
                .padding([4, 8])
                .on_press(Message::Browse(BrowseMsg::SelectDiffFile(i)))
                .into()
        });

        let file_list = scrollable(column(files).spacing(2))
            .height(Fill)
            .width(Length::Fixed(280.0));

        let diff = match (
            detail.files.get(self.selected),
            self.lines.get(self.selected),
        ) {
            (Some(file), Some(lines)) => {
                let colored = self
                    .colored
                    .get(self.selected)
                    .and_then(|c| c.as_ref())
                    .and_then(|c| c.as_deref());
                file_diff_view(file, lines, colored, None, |_| None, |_| None)
            }
            _ => text("").into(),
        };

        column![head, row![file_list, diff].spacing(12).height(Fill)]
            .spacing(12)
            .into()
    }
}

/// `Name <email>`, or just the name.
fn person(name: &str, email: &str) -> String {
    if email.is_empty() {
        name.to_string()
    } else {
        format!("{name} <{email}>")
    }
}

/// One file's diff with its parsed and coloured lines, ready to show.
#[derive(Debug, Clone)]
pub struct PreparedDiff {
    file: FileDiff,
    lines: Vec<DiffLine>,
    colored: Option<Vec<highlight::Line>>,
}

impl PreparedDiff {
    pub fn new(file: FileDiff) -> Self {
        let lines = file.lines();
        let colored = highlight::diff(&file.path, &lines);
        Self {
            file,
            lines,
            colored,
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        self.view_with(None, |_| None, |_| None)
    }

    /// The diff, with whatever `after` gives shown below a line and `top`
    /// above them all.
    pub fn view_with<'a>(
        &'a self,
        top: Option<Element<'a, Message>>,
        after: impl Fn(&DiffLine) -> Option<Element<'a, Message>>,
        press: impl Fn(&DiffLine) -> Option<Message>,
    ) -> Element<'a, Message> {
        file_diff_view(
            &self.file,
            &self.lines,
            self.colored.as_deref(),
            top,
            after,
            press,
        )
    }

    /// Whether the shown part of the diff has this line.
    pub fn has_line(&self, old_side: bool, line: u32) -> bool {
        self.lines
            .iter()
            .take(MAX_DIFF_LINES)
            .any(|l| at(l, old_side, line))
    }

    pub fn file(&self) -> &FileDiff {
        &self.file
    }

    pub fn path(&self) -> &str {
        &self.file.path
    }
}

/// Whether a diff line is line `line` of the old or new file.
pub(crate) fn at(l: &DiffLine, old_side: bool, line: u32) -> bool {
    (if old_side { l.old } else { l.new }) == Some(line)
}

fn file_diff_view<'a>(
    file: &'a FileDiff,
    lines: &'a [DiffLine],
    colored: Option<&'a [highlight::Line]>,
    top: Option<Element<'a, Message>>,
    after: impl Fn(&DiffLine) -> Option<Element<'a, Message>>,
    press: impl Fn(&DiffLine) -> Option<Message>,
) -> Element<'a, Message> {
    let title = match &file.old_path {
        Some(old) => format!("{old} → {}", file.path),
        None => file.path.clone(),
    };
    let header = text(title).size(14).font(bold());

    let body: Element<'_, Message> = if file.binary {
        text("Binary file changed; no text diff.").into()
    } else if file.patch.is_none() {
        if file.too_large || file.additions + file.deletions > 0 {
            text("This diff is too large to show here.").into()
        } else if file.status == DiffStatus::Renamed {
            text("Renamed without changes.").into()
        } else {
            text("No text changes.").into()
        }
    } else {
        let total = lines.len();
        let mut col = column![].spacing(0);
        for (i, line) in lines.iter().take(MAX_DIFF_LINES).enumerate() {
            let shown = diff_line(line, colored.and_then(|c| c.get(i)), false);
            col = col.push(match press(line) {
                Some(message) => button(shown)
                    .style(button::text)
                    .padding(0)
                    .width(Fill)
                    .on_press(message)
                    .into(),
                None => shown,
            });
            col = col.push(after(line));
        }
        if total > MAX_DIFF_LINES {
            col = col.push(
                container(
                    text(format!(
                        "… {} more lines not shown.",
                        total - MAX_DIFF_LINES
                    ))
                    .size(12)
                    .style(text::warning),
                )
                .padding(8),
            );
        }
        scrollable(col).height(Fill).width(Fill).into()
    };

    column![header]
        .push(top)
        .push(body)
        .spacing(8)
        .width(Fill)
        .into()
}

/// One diff line: old and new line numbers, then the coloured text on a
/// green/red/blue tint. `selected` marks a line picked for a line action.
pub(crate) fn diff_line<'a>(
    line: &'a DiffLine,
    colored: Option<&'a highlight::Line>,
    selected: bool,
) -> Element<'a, Message> {
    let number = |n: Option<u32>| {
        text(n.map(|n| n.to_string()).unwrap_or_default())
            .font(Font::MONOSPACE)
            .size(12)
            .style(text::secondary)
            .width(Length::Fixed(44.0))
            .align_x(iced::alignment::Horizontal::Right)
    };
    let (marker, background) = match line.kind {
        LineKind::Added => ("+", Some(Color::from_rgba(0.18, 0.75, 0.38, 0.18))),
        LineKind::Removed => ("-", Some(Color::from_rgba(0.90, 0.28, 0.28, 0.18))),
        LineKind::Hunk => ("", Some(Color::from_rgba(0.35, 0.50, 0.95, 0.14))),
        LineKind::Context | LineKind::NoNewline => (" ", None),
    };
    let content: Element<'a, Message> = match (line.kind, colored) {
        (LineKind::Added | LineKind::Removed | LineKind::Context, Some(pieces)) => {
            let mut spans = vec![iced::widget::span(marker).color(highlight::default_color())];
            spans.extend(highlight::spans(pieces));
            iced::widget::rich_text(spans)
                .font(Font::MONOSPACE)
                .size(13)
                .width(Fill)
                .into()
        }
        (LineKind::Hunk | LineKind::NoNewline, _) => text(format!("{marker}{}", line.text))
            .font(Font::MONOSPACE)
            .size(13)
            .width(Fill)
            .style(text::secondary)
            .into(),
        _ => text(format!("{marker}{}", line.text.replace('\t', "    ")))
            .font(Font::MONOSPACE)
            .size(13)
            .width(Fill)
            .color(highlight::default_color())
            .into(),
    };

    container(
        row![number(line.old), number(line.new), content]
            .spacing(8)
            .align_y(iced::Center),
    )
    .padding([1, 6])
    .width(Fill)
    .style(move |theme: &iced::Theme| {
        let primary = theme.palette().primary;
        container::Style {
            background: if selected {
                Some(Color { a: 0.35, ..primary }.into())
            } else {
                background.map(Into::into)
            },
            border: iced::Border {
                color: if selected {
                    primary
                } else {
                    Color::TRANSPARENT
                },
                width: if selected { 1.0 } else { 0.0 },
                radius: 2.0.into(),
            },
            ..container::Style::default()
        }
    })
    .into()
}

fn status_style(status: DiffStatus) -> fn(&iced::Theme) -> text::Style {
    match status {
        DiffStatus::Added => text::success,
        DiffStatus::Deleted => text::danger,
        DiffStatus::Renamed | DiffStatus::Copied => text::warning,
        DiffStatus::Modified => text::primary,
    }
}
