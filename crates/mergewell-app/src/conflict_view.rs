//! The Changes tab's view of a conflicted file: each conflict with your
//! version and the incoming one side by side, and buttons to pick.
//!
//! git's "ours"/"theirs" are swapped during a rebase; everything here is
//! labelled "yours" and "incoming" and mapped to git's sides once.

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Color, Element, Fill, Font, Length};
use mergewell_core::{ConflictFile, Operation, Pick, Region, Side, resolve_regions};

use crate::{LocalMsg, Message, bold};

/// Lines of unchanged text shown around each conflict.
const CONTEXT: usize = 3;

/// A conflicted file and the picks made so far, one per conflict.
#[derive(Debug, Clone)]
pub struct ConflictView {
    pub file: ConflictFile,
    pub picks: Vec<Option<Pick>>,
    /// In a rebase, your version is git's "theirs".
    yours_is_theirs: bool,
}

/// What a resolve button means, in the user's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Yours,
    Incoming,
    YoursThenIncoming,
    IncomingThenYours,
}

impl ConflictView {
    pub fn new(file: ConflictFile, operation: Option<&Operation>) -> Self {
        let picks = vec![None; file.conflict_count()];
        Self {
            file,
            picks,
            yours_is_theirs: operation.is_some_and(Operation::yours_is_theirs),
        }
    }

    /// git's side holding your version, or the incoming one.
    pub fn side(&self, yours: bool) -> Side {
        match (yours, self.yours_is_theirs) {
            (true, false) | (false, true) => Side::Ours,
            _ => Side::Theirs,
        }
    }

    /// The git pick for a choice.
    pub fn pick(&self, choice: Choice) -> Pick {
        let yours_first = |yours_first: bool| match (yours_first, self.side(true)) {
            (true, Side::Ours) | (false, Side::Theirs) => Pick::OursThenTheirs,
            _ => Pick::TheirsThenOurs,
        };
        match choice {
            Choice::Yours if self.side(true) == Side::Ours => Pick::Ours,
            Choice::Yours => Pick::Theirs,
            Choice::Incoming if self.side(false) == Side::Ours => Pick::Ours,
            Choice::Incoming => Pick::Theirs,
            Choice::YoursThenIncoming => yours_first(true),
            Choice::IncomingThenYours => yours_first(false),
        }
    }

    pub fn choose(&mut self, conflict: usize, choice: Choice) {
        let pick = self.pick(choice);
        if let Some(slot) = self.picks.get_mut(conflict) {
            *slot = Some(pick);
        }
    }

    /// The whole file, once every conflict has a pick.
    pub fn resolved(&self) -> Option<String> {
        resolve_regions(self.file.regions.as_ref()?, &self.picks)
    }

    fn choice_of(&self, pick: Pick) -> Choice {
        [
            Choice::Yours,
            Choice::Incoming,
            Choice::YoursThenIncoming,
            Choice::IncomingThenYours,
        ]
        .into_iter()
        .find(|c| self.pick(*c) == pick)
        .unwrap_or(Choice::Yours)
    }

    pub fn view(&self, idle: bool) -> Element<'_, Message> {
        let path = self.file.path.as_str();
        let small = |label: &'static str, msg: Option<Message>| {
            button(text(label).size(12))
                .style(button::secondary)
                .padding([3, 8])
                .on_press_maybe(msg.filter(|_| idle))
        };
        let open = small(
            "Open in editor",
            Some(LocalMsg::OpenInEditor(path.into()).into()),
        );
        let mark = small(
            "Mark resolved",
            Some(LocalMsg::MarkResolved(path.into()).into()),
        );

        // Deleted on one side, changed on the other: keep or delete.
        if self.file.delete_vs_modify() {
            let yours_kept = match self.side(true) {
                Side::Ours => self.file.sides.ours,
                Side::Theirs => self.file.sides.theirs,
            };
            let what = if yours_kept {
                "You changed this file; the incoming side deleted it."
            } else {
                "You deleted this file; the incoming side changed it."
            };
            // Keeping it takes the side that still has it; deleting, the other.
            let (keep_side, delete_side) = if yours_kept {
                (self.side(true), self.side(false))
            } else {
                (self.side(false), self.side(true))
            };
            return column![
                text(path).size(14).font(bold()),
                text(what).size(13),
                row![
                    small(
                        "Keep the file",
                        Some(LocalMsg::ResolveFile(path.into(), keep_side).into())
                    ),
                    small(
                        "Delete it",
                        Some(LocalMsg::ResolveFile(path.into(), delete_side).into())
                    ),
                ]
                .spacing(8),
            ]
            .spacing(10)
            .into();
        }

        let whole_file = row![
            small(
                "Use yours for the whole file",
                Some(LocalMsg::ResolveFile(path.into(), self.side(true)).into())
            ),
            small(
                "Use incoming for the whole file",
                Some(LocalMsg::ResolveFile(path.into(), self.side(false)).into())
            ),
            Space::new().width(Fill),
            open,
            mark,
        ]
        .spacing(8)
        .align_y(iced::Center);

        let Some(regions) = &self.file.regions else {
            return column![
                text(path).size(14).font(bold()),
                text("Binary file, or no conflict markers left: pick a whole side, or edit it and mark it resolved.")
                    .size(13)
                    .style(text::secondary),
                whole_file,
            ]
            .spacing(10)
            .into();
        };

        let total = self.picks.len();
        let done = self.picks.iter().filter(|p| p.is_some()).count();
        let mut col = column![].spacing(10);
        let mut index = 0;
        for (i, region) in regions.iter().enumerate() {
            match region {
                Region::Common(common) => {
                    let excerpt = context(common, i > 0, i + 1 < regions.len());
                    if !excerpt.is_empty() {
                        col = col.push(code(excerpt, None));
                    }
                }
                Region::Conflict {
                    ours, base, theirs, ..
                } => {
                    col = col.push(self.conflict(index, ours, base.as_deref(), theirs, idle));
                    index += 1;
                }
            }
        }
        let save = button(text(if done == total {
            "Save resolution".to_string()
        } else {
            format!("Save resolution ({done} of {total} picked)")
        }))
        .padding([6, 14])
        .on_press_maybe((idle && done == total).then(|| LocalMsg::SaveResolution.into()));

        column![
            row![
                text(path).size(14).font(bold()).width(Fill),
                text(format!(
                    "{total} conflict{}",
                    if total == 1 { "" } else { "s" }
                ))
                .size(12)
                .style(text::secondary),
            ]
            .align_y(iced::Center),
            whole_file,
            scrollable(col).height(Fill),
            save,
        ]
        .spacing(10)
        .into()
    }

    fn conflict<'a>(
        &self,
        index: usize,
        ours: &'a str,
        base: Option<&'a str>,
        theirs: &'a str,
        idle: bool,
    ) -> Element<'a, Message> {
        let (yours, incoming) = match self.side(true) {
            Side::Ours => (ours, theirs),
            Side::Theirs => (theirs, ours),
        };
        let picked = self
            .picks
            .get(index)
            .copied()
            .flatten()
            .map(|p| self.choice_of(p));
        let choice = |label: &'static str, c: Choice| {
            button(text(label).size(12))
                .style(if picked == Some(c) {
                    button::primary
                } else {
                    button::secondary
                })
                .padding([3, 8])
                .on_press_maybe(idle.then(|| LocalMsg::ConflictPick(index, c).into()))
        };
        let side = |title: &'static str, body: &'a str, tint: Color| {
            column![
                text(title).size(12).font(bold()),
                code(body.to_string(), Some(tint)),
            ]
            .spacing(4)
            .width(Fill)
        };
        let mut col = column![
            row![
                side("Yours", yours, Color::from_rgba(0.18, 0.75, 0.38, 0.16)),
                side(
                    "Incoming",
                    incoming,
                    Color::from_rgba(0.35, 0.50, 0.95, 0.16)
                ),
            ]
            .spacing(10),
        ]
        .spacing(6);
        if let Some(base) = base {
            col = col.push(
                column![
                    text("Before both changes").size(11).style(text::secondary),
                    code(
                        base.to_string(),
                        Some(Color::from_rgba(0.5, 0.5, 0.5, 0.12))
                    ),
                ]
                .spacing(2),
            );
        }
        col = col.push(
            row![
                choice("Use yours", Choice::Yours),
                choice("Use incoming", Choice::Incoming),
                choice("Both, yours first", Choice::YoursThenIncoming),
                choice("Both, incoming first", Choice::IncomingThenYours),
            ]
            .spacing(6),
        );
        container(col)
            .padding(8)
            .width(Fill)
            .style(container::rounded_box)
            .into()
    }
}

/// The lines of unchanged text worth showing between conflicts: the end
/// of it before a conflict, the start of it after one.
fn context(common: &str, after_conflict: bool, before_conflict: bool) -> String {
    let lines: Vec<&str> = common.split_inclusive('\n').collect();
    if lines.len() <= CONTEXT * 2 + 1 {
        return common.to_string();
    }
    let mut out = String::new();
    if after_conflict {
        out.extend(lines[..CONTEXT].iter().copied());
    }
    let hidden = lines.len()
        - if after_conflict { CONTEXT } else { 0 }
        - if before_conflict { CONTEXT } else { 0 };
    out.push_str(&format!("… {hidden} unchanged lines …\n"));
    if before_conflict {
        out.extend(lines[lines.len() - CONTEXT..].iter().copied());
    }
    out
}

/// Text in a monospace block, on a tint if given.
fn code<'a>(body: String, tint: Option<Color>) -> Element<'a, Message> {
    let shown = body.replace('\r', "").replace('\t', "    ");
    let shown = shown.strip_suffix('\n').unwrap_or(&shown).to_string();
    container(
        text(if shown.is_empty() {
            "(nothing)".to_string()
        } else {
            shown
        })
        .font(Font::MONOSPACE)
        .size(13),
    )
    .padding([4, 8])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: tint.map(Into::into),
        ..container::Style::default()
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mergewell_core::{ConflictSides, parse_conflict_markers};

    fn view(rebase: bool) -> ConflictView {
        let file = ConflictFile {
            path: "f".into(),
            sides: ConflictSides {
                base: true,
                ours: true,
                theirs: true,
            },
            regions: parse_conflict_markers(
                "a\n<<<<<<< HEAD\nOURS\n=======\nTHEIRS\n>>>>>>> x\nc\n",
            ),
        };
        let op = if rebase {
            Operation::Rebase {
                onto_sha: String::new(),
                branch: None,
                onto: "origin/main".into(),
                step: 1,
                total: 1,
                commit: None,
            }
        } else {
            Operation::Merge {
                incoming: "origin/main".into(),
            }
        };
        ConflictView::new(file, Some(&op))
    }

    #[test]
    fn yours_and_incoming_follow_the_operation() {
        // Merge: yours is git's ours.
        let mut merge = view(false);
        merge.choose(0, Choice::Yours);
        assert_eq!(merge.resolved().unwrap(), "a\nOURS\nc\n");
        merge.choose(0, Choice::YoursThenIncoming);
        assert_eq!(merge.resolved().unwrap(), "a\nOURS\nTHEIRS\nc\n");
        // Rebase: yours is git's theirs.
        let mut rebase = view(true);
        rebase.choose(0, Choice::Yours);
        assert_eq!(rebase.resolved().unwrap(), "a\nTHEIRS\nc\n");
        rebase.choose(0, Choice::YoursThenIncoming);
        assert_eq!(rebase.resolved().unwrap(), "a\nTHEIRS\nOURS\nc\n");
        assert_eq!(rebase.side(true), Side::Theirs);
        assert_eq!(merge.side(true), Side::Ours);
    }

    #[test]
    fn nothing_saved_until_every_conflict_is_picked() {
        assert_eq!(view(false).resolved(), None);
    }

    #[test]
    fn long_unchanged_stretches_are_shortened() {
        let common: String = (1..=20).map(|i| format!("{i}\n")).collect();
        let shown = context(&common, true, true);
        assert_eq!(shown, "1\n2\n3\n… 14 unchanged lines …\n18\n19\n20\n");
        assert_eq!(context("1\n2\n", true, true), "1\n2\n");
    }
}
