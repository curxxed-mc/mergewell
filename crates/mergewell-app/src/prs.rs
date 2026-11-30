//! The Pull requests tab (merge requests on GitLab): open PRs, one PR's
//! description and diffs, checking one out, and opening a new one.

use iced::widget::{
    button, checkbox, column, container, pick_list, row, scrollable, text, text_editor, text_input,
};
use iced::{Element, Fill, Length};
use mergewell_core::FileDiff;
use mergewell_forge::{CheckState, Checks, ChecksStatus, MergeMethod, PullRequest};

use crate::PrMsg;
use crate::commit::PreparedDiff;
use crate::{Message, bold};

/// What this forge calls them, for labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Noun {
    #[default]
    PullRequest,
    MergeRequest,
}

impl Noun {
    pub fn from_kind(kind: mergewell_forge::ForgeKind) -> Self {
        match kind {
            mergewell_forge::ForgeKind::GitLab => Noun::MergeRequest,
            _ => Noun::PullRequest,
        }
    }

    pub fn from_client(client: &mergewell_forge::ForgeClient) -> Self {
        match client {
            mergewell_forge::ForgeClient::GitLab(_) => Noun::MergeRequest,
            _ => Noun::PullRequest,
        }
    }

    pub fn singular(self) -> &'static str {
        match self {
            Noun::PullRequest => "pull request",
            Noun::MergeRequest => "merge request",
        }
    }

    pub fn plural_title(self) -> &'static str {
        match self {
            Noun::PullRequest => "Pull requests",
            Noun::MergeRequest => "Merge requests",
        }
    }

    /// `#12` or `!12`.
    pub fn number(self, n: u64) -> String {
        match self {
            Noun::PullRequest => format!("#{n}"),
            Noun::MergeRequest => format!("!{n}"),
        }
    }

    /// Local branch name for a checked-out PR.
    pub fn local_branch(self, n: u64) -> String {
        match self {
            Noun::PullRequest => format!("pr/{n}"),
            Noun::MergeRequest => format!("mr/{n}"),
        }
    }
}

pub struct OpenPr {
    pub pr: PullRequest,
    /// Its CI checks: `None` until first loaded.
    pub checks: Option<Result<Checks, String>>,
    /// `None` while loading.
    files: Option<Result<Vec<FileDiff>, String>>,
    selected: usize,
    diff: Option<PreparedDiff>,
}

pub struct NewPrForm {
    pub title: String,
    pub body: text_editor::Content,
    pub source: String,
    pub target: String,
    pub targets: Vec<String>,
    pub draft: bool,
    pub error: Option<String>,
    pub submitting: bool,
}

/// State of the tab for the open repository.
#[derive(Default)]
pub struct PrPanel {
    pub noun: Noun,
    /// `None` until loaded.
    pub list: Option<Result<Vec<PullRequest>, String>>,
    pub loading: bool,
    pub open: Option<OpenPr>,
    pub new: Option<NewPrForm>,
    /// Merge methods the forge lets us pick.
    pub merge_methods: Vec<MergeMethod>,
    pub merge_method: Option<MergeMethod>,
    pub delete_branch: bool,
    /// An action on the open PR waiting for confirmation.
    pub confirm: Option<PrAction>,
    /// An action on the open PR is running.
    pub acting: bool,
}

/// Actions on an open pull request that change it on the forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrAction {
    MarkReady,
    Merge,
    /// Merge although CI hasn't passed (after confirming).
    MergeAnyway,
    Close,
}

/// What the repo on disk adds: checkout and creating PRs from its branch.
pub struct LocalContext<'a> {
    pub branch: Option<&'a str>,
    /// The branch has been pushed (has an upstream).
    pub pushed: bool,
    pub default_branch: Option<&'a str>,
}

impl PrPanel {
    /// Updates the open PR (and the list entry) after it changed on the forge.
    pub fn update_pr(&mut self, number: u64, f: impl Fn(&mut PullRequest)) {
        if let Some(open) = &mut self.open
            && open.pr.number == number
        {
            f(&mut open.pr);
        }
        if let Some(Ok(list)) = &mut self.list
            && let Some(p) = list.iter_mut().find(|p| p.number == number)
        {
            f(p);
        }
    }

    /// Drops a merged or closed PR from the list and closes its view.
    pub fn remove_pr(&mut self, number: u64) {
        if self.open.as_ref().is_some_and(|o| o.pr.number == number) {
            self.open = None;
        }
        if let Some(Ok(list)) = &mut self.list {
            list.retain(|p| p.number != number);
        }
    }

    pub fn open_pr(&mut self, pr: PullRequest) {
        self.confirm = None;
        self.open = Some(OpenPr {
            pr,
            checks: None,
            files: None,
            selected: 0,
            diff: None,
        });
    }

    /// New check results for the open PR (and its latest head commit).
    pub fn checks_loaded(&mut self, number: u64, result: Result<(PullRequest, Checks), String>) {
        if let Some(open) = &mut self.open
            && open.pr.number == number
        {
            open.checks = Some(result.map(|(pr, checks)| {
                open.pr.head_sha = pr.head_sha;
                checks
            }));
        }
    }

    /// The open PR has checks still running (worth rechecking soon).
    pub fn checks_pending(&self) -> bool {
        self.open
            .as_ref()
            .and_then(|o| o.checks.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.status() == ChecksStatus::Pending)
    }

    /// Why the open PR shouldn't be merged yet, or `None` if CI allows it.
    fn merge_blocker(&self) -> Option<String> {
        let checks = self.open.as_ref()?.checks.as_ref();
        let plural = |n: usize| if n == 1 { "check" } else { "checks" };
        match checks {
            None => Some("Checking CI…".into()),
            Some(Err(_)) => Some("CI checks couldn't be loaded".into()),
            Some(Ok(c)) => match c.status() {
                ChecksStatus::None | ChecksStatus::Passed => None,
                ChecksStatus::Pending => {
                    let n = c.count(CheckState::Pending);
                    Some(format!("Waiting for {n} {}", plural(n)))
                }
                ChecksStatus::Failed => {
                    let n = c.count(CheckState::Failed);
                    Some(format!("{n} {} failed", plural(n)))
                }
            },
        }
    }

    /// The open PR's CI checks: a summary, then each check with a link.
    fn checks_view<'a>(&'a self, open: &'a OpenPr) -> Element<'a, Message> {
        use crate::contrast::{self, Tone};
        let recheck = button(text("Recheck").size(12))
            .style(button::text)
            .padding([2, 6])
            .on_press(Message::Prs(PrMsg::RecheckChecks));
        let summary: Element<'a, Message> = match &open.checks {
            None => text("Checking CI…").size(12).style(text::secondary).into(),
            Some(Err(e)) => text(format!("Couldn't load CI checks: {e}"))
                .size(12)
                .style(contrast::style(Tone::Danger, contrast::page))
                .into(),
            Some(Ok(c)) => {
                let total = c.checks.len() - c.count(CheckState::Skipped);
                let (line, tone) = match c.status() {
                    ChecksStatus::None => (
                        format!("No CI checks on this {}.", self.noun.singular()),
                        Tone::Secondary,
                    ),
                    ChecksStatus::Passed => (
                        if total == 1 {
                            "CI passed (1 check)".to_string()
                        } else {
                            format!("CI passed (all {total} checks)")
                        },
                        Tone::Success,
                    ),
                    ChecksStatus::Pending => (
                        format!(
                            "CI running: {} of {total} still going",
                            c.count(CheckState::Pending)
                        ),
                        Tone::Primary,
                    ),
                    ChecksStatus::Failed => (
                        format!(
                            "CI failed: {} of {total} checks",
                            c.count(CheckState::Failed)
                        ),
                        Tone::Danger,
                    ),
                };
                text(line)
                    .size(12)
                    .style(contrast::style(tone, contrast::page))
                    .into()
            }
        };
        let mut col = column![row![summary, recheck].spacing(8).align_y(iced::Center)].spacing(2);
        if let Some(Ok(c)) = &open.checks {
            for check in c.checks.iter().take(8) {
                let (word, tone) = match check.state {
                    CheckState::Passed => ("passed", Tone::Success),
                    CheckState::Failed => ("failed", Tone::Danger),
                    CheckState::Pending => ("running", Tone::Primary),
                    CheckState::Skipped => ("skipped", Tone::Secondary),
                };
                let mut line = row![
                    text(word)
                        .size(11)
                        .width(Length::Fixed(52.0))
                        .style(contrast::style(tone, contrast::page)),
                    text(check.name.as_str()).size(12),
                ]
                .spacing(6)
                .align_y(iced::Center);
                if let Some(url) = &check.url {
                    line = line.push(
                        button(text("Details").size(11))
                            .style(button::text)
                            .padding([0, 4])
                            .on_press(Message::OpenWeb(url.clone())),
                    );
                }
                col = col.push(line);
            }
            if c.checks.len() > 8 {
                col = col.push(
                    text(format!(
                        "and {} more (Open on web for all)",
                        c.checks.len() - 8
                    ))
                    .size(11)
                    .style(text::secondary),
                );
            }
        }
        col.into()
    }

    pub fn files_loaded(&mut self, number: u64, files: Result<Vec<FileDiff>, String>) {
        if let Some(open) = &mut self.open
            && open.pr.number == number
        {
            open.files = Some(files);
            open.select(0);
        }
    }

    pub fn select_file(&mut self, index: usize) {
        if let Some(open) = &mut self.open {
            open.select(index);
        }
    }

    pub fn find(&self, number: u64) -> Option<&PullRequest> {
        match &self.list {
            Some(Ok(list)) => list.iter().find(|p| p.number == number),
            _ => None,
        }
        .or(self
            .open
            .as_ref()
            .map(|o| &o.pr)
            .filter(|p| p.number == number))
    }

    /// The open PR whose source is `branch`, if any.
    fn for_branch(&self, branch: &str) -> Option<&PullRequest> {
        match &self.list {
            Some(Ok(list)) => list
                .iter()
                .find(|p| p.source_branch == branch && !p.from_fork),
            _ => None,
        }
    }

    pub fn view<'a>(&'a self, idle: bool, local: Option<LocalContext<'a>>) -> Element<'a, Message> {
        if let Some(form) = &self.new {
            return self.new_view(form, idle);
        }
        if let Some(open) = &self.open {
            return self.detail_view(open, idle, local.is_some());
        }
        self.list_view(idle, local)
    }

    fn list_view<'a>(
        &'a self,
        idle: bool,
        local: Option<LocalContext<'a>>,
    ) -> Element<'a, Message> {
        let noun = self.noun;
        let count = match &self.list {
            Some(Ok(list)) => format!(" ({})", list.len()),
            _ => String::new(),
        };
        let mut header = row![
            text(format!(
                "Open {}{count}",
                noun.plural_title().to_lowercase()
            ))
            .size(16)
            .font(bold())
            .width(Fill),
            button(text("Refresh").size(13))
                .style(button::secondary)
                .padding([5, 10])
                .on_press_maybe((!self.loading).then_some(Message::Prs(PrMsg::PrsRefresh))),
        ]
        .spacing(8)
        .align_y(iced::Center);

        // From a repo on disk: offer to open a PR for the current branch.
        let mut hint: Option<Element<'a, Message>> = None;
        if let Some(ctx) = &local
            && let Some(branch) = ctx.branch
        {
            if let Some(existing) = self.for_branch(branch) {
                header = header.push(
                    button(
                        text(format!(
                            "Open {} for {branch}",
                            noun.number(existing.number)
                        ))
                        .size(13),
                    )
                    .padding([5, 10])
                    .on_press(Message::Prs(PrMsg::OpenPr(existing.number))),
                );
            } else if ctx.default_branch == Some(branch) {
                hint = Some(
                    text(format!(
                        "You're on {branch}. Create a branch for your changes to open a {} from it.",
                        noun.singular()
                    ))
                    .size(12)
                    .style(text::secondary)
                    .into(),
                );
            } else {
                header = header.push(
                    button(text(format!("New {} from {branch}", noun.singular())).size(13))
                        .padding([5, 10])
                        .on_press_maybe(
                            (idle && self.list.is_some())
                                .then_some(Message::Prs(PrMsg::NewPrStart)),
                        ),
                );
                if !ctx.pushed {
                    hint = Some(
                        text("This branch isn't pushed yet; it will be published first.")
                            .size(12)
                            .style(text::secondary)
                            .into(),
                    );
                }
            }
        }

        let body: Element<'a, Message> = match &self.list {
            None => text(format!("Loading {}…", noun.plural_title().to_lowercase())).into(),
            Some(Err(e)) => text(e).style(text::danger).into(),
            Some(Ok(list)) if list.is_empty() => {
                text(format!("No open {}.", noun.plural_title().to_lowercase())).into()
            }
            Some(Ok(list)) => scrollable(
                column(list.iter().map(|p| {
                    let mut title_row = row![
                        text(noun.number(p.number))
                            .size(13)
                            .style(text::secondary)
                            .width(Length::Fixed(56.0)),
                        text(&p.title).size(14).width(Fill),
                    ]
                    .spacing(8);
                    if p.draft {
                        title_row = title_row.push(text("Draft").size(11).style(text::secondary));
                    }
                    if p.from_fork {
                        title_row = title_row.push(text("fork").size(11).style(text::secondary));
                    }
                    button(
                        column![
                            title_row,
                            text(format!(
                                "{}  ·  {} → {}  ·  {}",
                                p.author, p.source_branch, p.target_branch, p.updated
                            ))
                            .size(12)
                            .style(text::secondary),
                        ]
                        .spacing(2),
                    )
                    .style(button::text)
                    .width(Fill)
                    .padding([6, 8])
                    .on_press(Message::Prs(PrMsg::OpenPr(p.number)))
                    .into()
                }))
                .spacing(2),
            )
            .height(Fill)
            .into(),
        };

        let mut col = column![header].spacing(10);
        if let Some(h) = hint {
            col = col.push(h);
        }
        col.push(body).into()
    }

    fn detail_view<'a>(
        &'a self,
        open: &'a OpenPr,
        idle: bool,
        local: bool,
    ) -> Element<'a, Message> {
        let noun = self.noun;
        let p = &open.pr;
        let mut actions = row![
            button(text(format!("← {}", noun.plural_title())).size(13))
                .style(button::secondary)
                .padding([5, 10])
                .on_press(Message::Prs(PrMsg::ClosePr)),
            text(format!("{} {}", noun.number(p.number), p.title))
                .size(18)
                .font(bold())
                .width(Fill),
            button(text("Open on web").size(13))
                .style(button::secondary)
                .padding([5, 10])
                .on_press(Message::OpenWeb(p.web_url.clone())),
        ]
        .spacing(10)
        .align_y(iced::Center);
        if local {
            actions = actions.push(
                button(text(format!("Check out as {}", noun.local_branch(p.number))).size(13))
                    .padding([5, 10])
                    .on_press_maybe(idle.then_some(Message::Prs(PrMsg::CheckoutPr(p.number)))),
            );
        }

        let mut meta = format!(
            "{}  ·  {} → {}  ·  updated {}",
            p.author, p.source_branch, p.target_branch, p.updated
        );
        if p.draft {
            meta.push_str("  ·  draft");
        }
        if p.from_fork {
            meta.push_str("  ·  from a fork");
        }

        let mut head = column![actions, text(meta).size(12).style(text::secondary)].spacing(6);
        if let Some(open) = &self.open {
            head = head.push(self.checks_view(open));
        }
        head = head.push(self.merge_bar(p, idle));
        if !p.body.trim().is_empty() {
            head = head.push(
                container(scrollable(text(p.body.trim()).size(13)).height(Length::Shrink))
                    .padding(10)
                    .max_height(180)
                    .width(Fill)
                    .style(container::rounded_box),
            );
        }

        let files: Element<'a, Message> = match &open.files {
            None => text("Loading changes…").into(),
            Some(Err(e)) => text(e).style(text::danger).into(),
            Some(Ok(files)) if files.is_empty() => text("No file changes.").into(),
            Some(Ok(files)) => {
                let adds: usize = files.iter().map(|f| f.additions).sum();
                let dels: usize = files.iter().map(|f| f.deletions).sum();
                let list = scrollable(
                    column(files.iter().enumerate().map(|(i, f)| {
                        let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
                        button(
                            row![
                                text(f.status.letter().to_string()).size(12),
                                text(name).size(13).width(Fill),
                                text(format!("+{}", f.additions))
                                    .size(11)
                                    .style(text::success),
                                text(format!("−{}", f.deletions))
                                    .size(11)
                                    .style(text::danger),
                            ]
                            .spacing(6)
                            .align_y(iced::Center),
                        )
                        .style(if i == open.selected {
                            button::secondary
                        } else {
                            button::text
                        })
                        .width(Fill)
                        .padding([3, 6])
                        .on_press(Message::Prs(PrMsg::SelectPrFile(i)))
                        .into()
                    }))
                    .spacing(1),
                )
                .width(Length::Fixed(260.0))
                .height(Fill);
                let diff: Element<'a, Message> = match &open.diff {
                    Some(d) => d.view(),
                    None => text("").into(),
                };
                column![
                    row![
                        text(format!("{} file(s) changed", files.len())).size(13),
                        text(format!("+{adds}")).size(13).style(text::success),
                        text(format!("−{dels}")).size(13).style(text::danger),
                    ]
                    .spacing(10),
                    row![list, diff].spacing(12).height(Fill),
                ]
                .spacing(8)
                .into()
            }
        };

        column![head, files].spacing(12).height(Fill).into()
    }

    /// Mark ready, merge (method + delete branch) and close, with a
    /// confirmation step for merge and close.
    fn merge_bar<'a>(&'a self, p: &'a PullRequest, idle: bool) -> Element<'a, Message> {
        let noun = self.noun;
        let free = idle && !self.acting;
        if let Some(action) = self.confirm {
            let (question, label, danger) = match action {
                PrAction::Merge => (
                    format!(
                        "Merge {} into {}{}?",
                        noun.number(p.number),
                        p.target_branch,
                        if self.delete_branch && !p.from_fork {
                            format!(" and delete {}", p.source_branch)
                        } else {
                            String::new()
                        }
                    ),
                    "Confirm merge",
                    false,
                ),
                PrAction::MergeAnyway => (
                    format!(
                        "CI hasn't passed ({}). Merge {} into {} anyway?",
                        self.merge_blocker()
                            .unwrap_or_else(|| "it passed meanwhile".into())
                            .to_lowercase(),
                        noun.number(p.number),
                        p.target_branch
                    ),
                    "Merge anyway",
                    true,
                ),
                PrAction::Close => (
                    format!("Close {} without merging?", noun.number(p.number)),
                    "Close",
                    true,
                ),
                PrAction::MarkReady => (String::new(), "", false),
            };
            return container(
                row![
                    text(question).size(13).width(Fill),
                    button(text(label).size(13))
                        .style(if danger {
                            button::danger
                        } else {
                            button::primary
                        })
                        .padding([5, 12])
                        .on_press_maybe(free.then_some(Message::Prs(PrMsg::PrRun(action)))),
                    button(text("Cancel").size(13))
                        .style(button::secondary)
                        .padding([5, 12])
                        .on_press(Message::Prs(PrMsg::PrCancelConfirm)),
                ]
                .spacing(8)
                .align_y(iced::Center),
            )
            .padding(8)
            .style(container::rounded_box)
            .into();
        }

        let mut bar = row![].spacing(8).align_y(iced::Center);
        if p.draft {
            bar = bar
                .push(
                    button(text("Mark as ready").size(13))
                        .padding([5, 12])
                        .on_press_maybe(
                            free.then_some(Message::Prs(PrMsg::PrRun(PrAction::MarkReady))),
                        ),
                )
                .push(
                    text("Drafts can't be merged until they're marked ready.")
                        .size(12)
                        .style(text::secondary),
                );
        } else {
            bar = bar
                .push(
                    pick_list(self.merge_methods.as_slice(), self.merge_method, |v| {
                        PrMsg::PrMergeMethod(v).into()
                    })
                    .text_size(13)
                    .padding([5, 10]),
                )
                .push(
                    checkbox(self.delete_branch && !p.from_fork)
                        .label(format!("Delete {} after merge", p.source_branch))
                        .text_size(13)
                        .on_toggle_maybe(
                            (!p.from_fork).then_some(|v| PrMsg::PrDeleteBranch(v).into()),
                        ),
                )
                .push(
                    button(text("Merge…").size(13))
                        .padding([5, 12])
                        .on_press_maybe(
                            (free && self.merge_method.is_some() && self.merge_blocker().is_none())
                                .then_some(Message::Prs(PrMsg::PrConfirm(PrAction::Merge))),
                        ),
                );
            // CI hasn't passed: say why, and keep a deliberate way through.
            if let Some(reason) = self.merge_blocker() {
                bar = bar.push(text(reason).size(12).style(text::secondary)).push(
                    button(text("Merge anyway…").size(13))
                        .style(button::secondary)
                        .padding([5, 12])
                        .on_press_maybe(
                            (free && self.merge_method.is_some())
                                .then_some(Message::Prs(PrMsg::PrConfirm(PrAction::MergeAnyway))),
                        ),
                );
            }
        }
        bar = bar.push(iced::widget::Space::new().width(Fill)).push(
            button(text("Close…").size(13))
                .style(button::secondary)
                .padding([5, 12])
                .on_press_maybe(free.then_some(Message::Prs(PrMsg::PrConfirm(PrAction::Close)))),
        );
        if self.acting {
            bar = bar.push(text("Working…").size(12).style(text::secondary));
        }
        bar.into()
    }

    fn new_view<'a>(&'a self, form: &'a NewPrForm, idle: bool) -> Element<'a, Message> {
        let noun = self.noun;
        let can_submit = idle && !form.submitting && !form.title.trim().is_empty();
        let mut col = column![
            text(format!("New {}", noun.singular()))
                .size(18)
                .font(bold()),
            row![
                text(format!("From {} into", form.source)).size(14),
                pick_list(form.targets.as_slice(), Some(form.target.clone()), |v| {
                    PrMsg::NewPrTarget(v).into()
                })
                .padding([5, 10]),
            ]
            .spacing(8)
            .align_y(iced::Center),
            text_input("Title", &form.title)
                .on_input(|v| PrMsg::NewPrTitle(v).into())
                .padding(8),
            text_editor(&form.body)
                .placeholder("Description (optional)")
                .on_action(|v| PrMsg::NewPrBody(v).into())
                .height(Length::Fixed(160.0))
                .padding(8),
            checkbox(form.draft)
                .label("Open as a draft")
                .text_size(13)
                .on_toggle(|v| PrMsg::NewPrDraft(v).into()),
            row![
                button(text(if form.submitting {
                    "Creating…".to_string()
                } else {
                    format!("Create {}", noun.singular())
                }))
                .padding([8, 16])
                .on_press_maybe(can_submit.then_some(Message::Prs(PrMsg::NewPrSubmit))),
                button("Cancel")
                    .style(button::secondary)
                    .padding([8, 16])
                    .on_press(Message::Prs(PrMsg::NewPrCancel)),
            ]
            .spacing(8),
        ]
        .spacing(10)
        .max_width(760);
        if let Some(e) = &form.error {
            col = col.push(text(e).size(13).style(text::danger));
        }
        scrollable(col).height(Fill).into()
    }
}

impl OpenPr {
    fn select(&mut self, index: usize) {
        self.selected = index;
        self.diff = match &self.files {
            Some(Ok(files)) => files.get(index).cloned().map(PreparedDiff::new),
            _ => None,
        };
    }
}
