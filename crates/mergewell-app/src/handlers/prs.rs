//! Pull/merge requests: listing, reviewing, creating, and acting on them.

use iced::Task;
use iced::widget::text_editor;
use mergewell_core::{Repository, SwitchMode};
use mergewell_forge::{ForgeClient, RepoRef};

use crate::prs::{NewPrForm, Noun, PrAction};
use crate::{App, LocalMsg, Message, View, in_background};

/// Pull/merge requests: listing, reviewing, creating, and acting on them.
#[derive(Debug, Clone)]
pub enum PrMsg {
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
    /// Fresh CI checks for a PR (with its latest head commit).
    ChecksLoaded(
        u64,
        Result<(mergewell_forge::PullRequest, mergewell_forge::Checks), String>,
    ),
    /// Reload the open PR's checks (the Recheck button).
    RecheckChecks,
    /// Time to look again at checks that were still running.
    ChecksTick,
}

impl From<PrMsg> for Message {
    fn from(msg: PrMsg) -> Self {
        Message::Prs(msg)
    }
}

impl App {
    pub(crate) fn update_prs(&mut self, msg: PrMsg) -> Task<Message> {
        match msg {
            PrMsg::PrsLoaded(result) => {
                self.prs.loading = false;
                self.prs.list = Some(result);
            }
            PrMsg::PrsRefresh => return self.load_prs(),
            PrMsg::OpenPr(number) => {
                if let Some(pr) = self.prs.find(number).cloned()
                    && let Some((client, forge)) = self.pr_context()
                {
                    self.prs.open_pr(pr);
                    let files = Task::perform(
                        in_background(move || {
                            let files = client
                                .pull_request_files(&forge, number)
                                .map_err(|e| e.to_string());
                            (number, files)
                        }),
                        |(n, files)| Message::Prs(PrMsg::PrFilesLoaded(n, files)),
                    );
                    return Task::batch([files, self.load_checks()]);
                }
            }
            PrMsg::PrFilesLoaded(number, files) => self.prs.files_loaded(number, files),
            PrMsg::ChecksLoaded(number, result) => self.prs.checks_loaded(number, result),
            PrMsg::RecheckChecks => return self.load_checks(),
            PrMsg::ChecksTick => {
                if self.prs.checks_pending() {
                    return self.load_checks();
                }
            }
            PrMsg::ClosePr => self.prs.open = None,
            PrMsg::SelectPrFile(i) => self.prs.select_file(i),
            PrMsg::CheckoutPr(number) => {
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
            PrMsg::NewPrStart => {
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
            PrMsg::NewPrTitle(v) => {
                if let Some(f) = &mut self.prs.new {
                    f.title = v;
                }
            }
            PrMsg::NewPrBody(action) => {
                if let Some(f) = &mut self.prs.new {
                    f.body.perform(action);
                }
            }
            PrMsg::NewPrTarget(v) => {
                if let Some(f) = &mut self.prs.new {
                    f.target = v;
                }
            }
            PrMsg::NewPrDraft(v) => {
                if let Some(f) = &mut self.prs.new {
                    f.draft = v;
                }
            }
            PrMsg::NewPrCancel => self.prs.new = None,
            PrMsg::NewPrSubmit => {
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
                    |v| PrMsg::PrCreated(v).into(),
                );
            }
            PrMsg::PrCreated(result) => match result {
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
                    return self.update(Message::Prs(PrMsg::OpenPr(number)));
                }
                Err(e) => {
                    if let Some(f) = &mut self.prs.new {
                        f.submitting = false;
                        f.error = Some(e);
                    }
                }
            },
            PrMsg::PrConfirm(action) => self.prs.confirm = Some(action),
            PrMsg::PrCancelConfirm => self.prs.confirm = None,
            PrMsg::PrMergeMethod(m) => self.prs.merge_method = Some(m),
            PrMsg::PrDeleteBranch(on) => self.prs.delete_branch = on,
            PrMsg::PrRun(action) => {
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
                            PrAction::Merge | PrAction::MergeAnyway => {
                                client.merge_pull_request(&forge, &open, method, delete)
                            }
                            PrAction::Close => client.close_pull_request(&forge, open.number),
                        };
                        (number, action, result.map_err(|e| e.to_string()))
                    }),
                    |(n, a, r)| Message::Prs(PrMsg::PrActionDone(n, a, r)),
                );
            }
            PrMsg::PrActionDone(number, action, result) => {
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
                        PrAction::Merge | PrAction::MergeAnyway => {
                            self.prs.remove_pr(number);
                            self.notice = Some(format!("Merged {label}."));
                            // Pull the merge into a local copy, if one is open.
                            if matches!(self.view, View::Local(_)) {
                                return self.update(Message::Local(LocalMsg::Fetch));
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
        }
        Task::none()
    }
}

impl App {
    /// Loads the open PR's CI checks in the background. Re-reads the PR
    /// first, so a push since it was opened (a new head commit) counts.
    pub(crate) fn load_checks(&self) -> Task<Message> {
        let (Some(number), Some((client, forge))) = (
            self.prs.open.as_ref().map(|o| o.pr.number),
            self.pr_context(),
        ) else {
            return Task::none();
        };
        let shown = self.prs.open.as_ref().map(|o| o.pr.clone());
        Task::perform(
            in_background(move || {
                let latest = client
                    .pull_requests(&forge)
                    .ok()
                    .and_then(|list| list.into_iter().find(|p| p.number == number))
                    .or(shown)
                    .ok_or_else(|| "it's no longer open".to_string());
                let result = latest.and_then(|pr| {
                    client
                        .checks(&forge, &pr)
                        .map(|checks| (pr, checks))
                        .map_err(|e| e.to_string())
                });
                (number, result)
            }),
            |(n, r)| Message::Prs(PrMsg::ChecksLoaded(n, r)),
        )
    }

    /// The forge client and repo behind the open repository's PRs.
    pub(crate) fn pr_context(&self) -> Option<(ForgeClient, RepoRef)> {
        match &self.view {
            View::Remote(repo) => repo.loader(),
            View::Local(repo) => {
                let forge = repo.forge()?.clone();
                Some((self.client_for(&forge), forge))
            }
            View::Empty => None,
        }
    }

    pub(crate) fn load_prs(&mut self) -> Task<Message> {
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
            |v| PrMsg::PrsLoaded(v).into(),
        )
    }
}
