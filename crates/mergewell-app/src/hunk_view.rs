//! The Changes tab's diff of one file: its staged and unstaged changes as
//! hunks, with buttons to stage, unstage or discard a hunk, and lines you
//! can click to act on just those.

use std::collections::BTreeSet;

use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Color, Element, Fill, Font};
use mergewell_core::{DiffLine, DiffStatus, FilePatch, LineKind, Selection, WorkingDiff};

use crate::commit::{MAX_DIFF_LINES, PreparedDiff, diff_line};
use crate::{LocalMsg, Message, bold, highlight};

/// Widget id of the diff's scroll area, so it keeps its place on refresh.
pub const DIFF_SCROLL: &str = "change-diff";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Staged,
    Unstaged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunkOp {
    Stage,
    Unstage,
    Discard,
}

impl HunkOp {
    fn verb(self) -> &'static str {
        match self {
            HunkOp::Stage => "Stage",
            HunkOp::Unstage => "Unstage",
            HunkOp::Discard => "Discard",
        }
    }
}

/// One side of a file's changes, ready to show.
#[derive(Debug, Clone)]
pub struct SideDiff {
    pub side: Side,
    pub diff: WorkingDiff,
    /// Display lines: each hunk's `@@` line followed by its lines.
    flat: Vec<DiffLine>,
    colored: Option<Vec<highlight::Line>>,
    /// Where each hunk's `@@` line sits in `flat`.
    hunk_starts: Vec<usize>,
    /// Shown instead of hunks when there are none (binary, no text…).
    fallback: PreparedDiff,
}

impl SideDiff {
    fn new(side: Side, diff: WorkingDiff) -> Self {
        let mut flat = Vec::new();
        let mut hunk_starts = Vec::new();
        if let Some(patch) = &diff.patch {
            for hunk in &patch.hunks {
                hunk_starts.push(flat.len());
                flat.push(DiffLine {
                    kind: LineKind::Hunk,
                    old: None,
                    new: None,
                    text: hunk.header.clone(),
                });
                flat.extend(hunk.lines.iter().map(|l| DiffLine {
                    kind: l.kind,
                    old: l.old,
                    new: l.new,
                    text: l.text.trim_end_matches('\r').to_string(),
                }));
            }
        }
        let colored = highlight::diff(&diff.file.path, &flat);
        let fallback = PreparedDiff::new(diff.file.clone());
        Self {
            side,
            diff,
            flat,
            colored,
            hunk_starts,
            fallback,
        }
    }

    pub fn patch(&self) -> Option<&FilePatch> {
        self.diff.patch.as_ref()
    }

    fn hunk_count(&self) -> usize {
        self.patch().map_or(0, |p| p.hunks.len())
    }
}

/// Lines picked in one hunk of one side, for a line action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub side: Side,
    pub hunk: usize,
    pub lines: BTreeSet<usize>,
    /// Where a Shift+click range starts.
    anchor: usize,
}

/// A file's staged and unstaged diffs, what's picked, and which hunk has
/// keyboard focus.
#[derive(Debug, Clone)]
pub struct ChangeDiffs {
    pub staged: Option<SideDiff>,
    pub unstaged: Option<SideDiff>,
    pub picked: Option<Picked>,
    pub focus: Option<(Side, usize)>,
}

impl ChangeDiffs {
    pub fn new(staged: Option<WorkingDiff>, unstaged: Option<WorkingDiff>) -> Self {
        let mut this = Self {
            staged: staged.map(|d| SideDiff::new(Side::Staged, d)),
            unstaged: unstaged.map(|d| SideDiff::new(Side::Unstaged, d)),
            picked: None,
            focus: None,
        };
        this.focus = this.targets().first().copied();
        this
    }

    pub fn side(&self, side: Side) -> Option<&SideDiff> {
        match side {
            Side::Staged => self.staged.as_ref(),
            Side::Unstaged => self.unstaged.as_ref(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.staged.is_none() && self.unstaged.is_none()
    }

    /// Every hunk, in the order shown: staged first.
    fn targets(&self) -> Vec<(Side, usize)> {
        [&self.staged, &self.unstaged]
            .into_iter()
            .flatten()
            .flat_map(|s| (0..s.hunk_count()).map(move |h| (s.side, h)))
            .collect()
    }

    /// Keeps focus from before a refresh if that hunk still exists.
    pub fn keep_focus(&mut self, focus: Option<(Side, usize)>) {
        if let Some(f) = focus
            && self.targets().contains(&f)
        {
            self.focus = Some(f);
        }
    }

    /// Moves keyboard focus to the previous (−1) or next (+1) hunk.
    pub fn move_focus(&mut self, delta: isize) {
        let targets = self.targets();
        let current = self
            .focus
            .and_then(|f| targets.iter().position(|t| *t == f));
        let next = match current {
            Some(i) => i.checked_add_signed(delta).filter(|&n| n < targets.len()),
            None => (!targets.is_empty()).then_some(0),
        };
        if let Some(n) = next {
            self.focus = Some(targets[n]);
        }
    }

    /// Clicking a changed line toggles it; with Shift, selects every
    /// changed line from the last one clicked, within the same hunk.
    pub fn toggle_line(&mut self, side: Side, hunk: usize, line: usize, range: bool) {
        // Lines of a file being deleted can't be picked (see side_view).
        if self
            .side(side)
            .is_some_and(|s| s.diff.file.status == DiffStatus::Deleted)
        {
            return;
        }
        // Which lines of the hunk can be picked (added or removed ones).
        let Some(changes): Option<Vec<bool>> = self
            .side(side)
            .and_then(SideDiff::patch)
            .and_then(|p| p.hunks.get(hunk))
            .map(|h| h.lines.iter().map(|l| l.is_change()).collect())
        else {
            return;
        };
        if !changes.get(line).copied().unwrap_or(false) {
            return;
        }
        self.focus = Some((side, hunk));
        match &mut self.picked {
            Some(p) if p.side == side && p.hunk == hunk => {
                if range {
                    let (a, b) = (p.anchor.min(line), p.anchor.max(line));
                    p.lines.extend((a..=b).filter(|&i| changes[i]));
                } else if !p.lines.remove(&line) {
                    p.lines.insert(line);
                }
                p.anchor = line;
                if p.lines.is_empty() {
                    self.picked = None;
                }
            }
            _ => {
                self.picked = Some(Picked {
                    side,
                    hunk,
                    lines: BTreeSet::from([line]),
                    anchor: line,
                });
            }
        }
    }

    /// What an action on this hunk covers: the picked lines if any are
    /// picked in it, otherwise the whole hunk.
    pub fn selection(&self, side: Side, hunk: usize) -> Selection {
        match &self.picked {
            Some(p) if p.side == side && p.hunk == hunk => Selection::Lines {
                hunk,
                lines: p.lines.clone(),
            },
            _ => Selection::Hunks(vec![hunk]),
        }
    }

    /// `idle`: nothing running. `can_discard`: discarding is possible
    /// (it needs a commit for the backup).
    pub fn view(&self, idle: bool, can_discard: bool) -> Element<'_, Message> {
        let both = self.staged.is_some() && self.unstaged.is_some();
        let mut col = column![].spacing(10);
        let mut budget = MAX_DIFF_LINES;
        for side in [&self.staged, &self.unstaged].into_iter().flatten() {
            if both {
                col = col.push(
                    text(match side.side {
                        Side::Staged => "Staged",
                        Side::Unstaged => "Not staged",
                    })
                    .size(13)
                    .font(bold()),
                );
            }
            col = col.push(self.side_view(side, idle, can_discard, &mut budget));
        }
        if budget == 0 {
            col = col.push(
                text("… more lines not shown.")
                    .size(12)
                    .style(text::warning),
            );
        }
        scrollable(col)
            .id(DIFF_SCROLL)
            .height(Fill)
            .width(Fill)
            .into()
    }

    fn side_view<'a>(
        &'a self,
        side: &'a SideDiff,
        idle: bool,
        can_discard: bool,
        budget: &mut usize,
    ) -> Element<'a, Message> {
        let Some(patch) = side.patch() else {
            // Binary, non-UTF-8 or no text: the plain diff, no hunk actions.
            return side.fallback.view();
        };
        // Picking lines of a file being deleted isn't supported: its one
        // hunk stages or discards as a whole.
        let lines_ok = side.diff.file.status != DiffStatus::Deleted;
        let mut col = column![].spacing(0);
        if !lines_ok {
            col = col.push(
                text("Deleted file: stage or discard it as a whole.")
                    .size(12)
                    .style(text::secondary),
            );
        }
        for (h, hunk) in patch.hunks.iter().enumerate() {
            if *budget == 0 {
                break;
            }
            let picked = self
                .picked
                .as_ref()
                .filter(|p| p.side == side.side && p.hunk == h);
            col = col.push(self.hunk_header(side.side, h, &hunk.header, picked, idle, can_discard));
            let start = side.hunk_starts[h];
            for (l, line) in hunk.lines.iter().enumerate() {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                let flat = start + 1 + l;
                let selected = picked.is_some_and(|p| p.lines.contains(&l));
                let shown = diff_line(
                    &side.flat[flat],
                    side.colored.as_ref().and_then(|c| c.get(flat)),
                    selected,
                );
                col = col.push(if line.is_change() && lines_ok {
                    button(shown)
                        .style(button::text)
                        .padding(0)
                        .width(Fill)
                        .on_press(LocalMsg::ToggleLine(side.side, h, l).into())
                        .into()
                } else {
                    shown
                });
            }
        }
        col.into()
    }

    fn hunk_header<'a>(
        &self,
        side: Side,
        hunk: usize,
        header: &'a str,
        picked: Option<&Picked>,
        idle: bool,
        can_discard: bool,
    ) -> Element<'a, Message> {
        let what = match picked {
            Some(p) if p.lines.len() == 1 => "1 line".to_string(),
            Some(p) => format!("{} lines", p.lines.len()),
            None => "hunk".to_string(),
        };
        let action = |op: HunkOp, enabled: bool| {
            button(text(format!("{} {what}", op.verb())).size(12))
                .style(if op == HunkOp::Discard {
                    button::secondary
                } else {
                    button::primary
                })
                .padding([2, 8])
                .on_press_maybe(
                    (idle && enabled).then(|| LocalMsg::HunkAction(side, hunk, op).into()),
                )
        };
        let mut bar = row![
            button(
                text(header)
                    .font(Font::MONOSPACE)
                    .size(12)
                    .style(text::secondary)
            )
            .style(button::text)
            .padding(0)
            .width(Fill)
            .on_press(LocalMsg::FocusHunk(side, hunk).into()),
        ]
        .spacing(6)
        .align_y(iced::Center);
        bar = match side {
            Side::Staged => bar.push(action(HunkOp::Unstage, true)),
            Side::Unstaged => bar
                .push(action(HunkOp::Stage, true))
                .push(action(HunkOp::Discard, can_discard)),
        };
        let focused = self.focus == Some((side, hunk));
        container(bar)
            .padding([3, 6])
            .width(Fill)
            .style(move |theme: &iced::Theme| container::Style {
                background: Some(Color::from_rgba(0.35, 0.50, 0.95, 0.14).into()),
                border: iced::Border {
                    color: if focused {
                        theme.palette().primary
                    } else {
                        Color::TRANSPARENT
                    },
                    width: if focused { 1.0 } else { 0.0 },
                    radius: 3.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }
}
