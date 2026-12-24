//! Syncing logins with other devices: the part of the Accounts screen about
//! it, and when it happens. The work is in [`mergewell_forge::sync`].

use iced::widget::{button, column, container, qr_code, row, text, text_input};
use iced::{Element, Fill, Length, Task};
use mergewell_forge::ForgeError;
use mergewell_forge::sync::{Exchange, LoginSync, REPOSITORY, SyncCode, Waiting};

use crate::accounts_ui::{Provider, Secret};
use crate::{App, Message, SettingsMsg, bold, github_client, in_background, sync_git_credentials};

#[derive(Debug, Clone)]
pub enum SyncMsg {
    /// Set it up with a new code. `true` replaces logins synced before.
    Start(bool),
    CodeTyped(String),
    Join,
    /// Setting up, joining or changing the code is done.
    Ready(Result<(), Failure>),
    Now,
    Exchanged(Box<Result<Option<Exchange>, String>>),
    ShowCode,
    HideCode,
    CopyCode,
    Ask(Question),
    Cancel,
    Stop,
    ChangeCode,
    SignIn(usize),
    Forget(usize),
}

#[derive(Debug, Clone)]
pub enum Failure {
    /// There are synced logins on the account already.
    Already(String),
    Other(String),
}

impl From<ForgeError> for Failure {
    fn from(e: ForgeError) -> Self {
        match e {
            ForgeError::AlreadySyncing(_) => Self::Already(e.to_string()),
            _ => Self::Other(e.to_string()),
        }
    }
}

/// What the user is asked to confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    Stop,
    ChangeCode,
    Replace,
}

pub struct SyncUi {
    sync: LoginSync,
    /// The GitHub account the logins are kept on, while syncing is on.
    owner: Option<String>,
    busy: bool,
    /// Something changed while a sync was running.
    again: bool,
    synced: bool,
    error: Option<String>,
    waiting: Vec<Waiting>,
    typed: String,
    shown: Option<(Secret, qr_code::Data)>,
    question: Option<Question>,
}

impl SyncUi {
    pub fn new(sync: LoginSync) -> Self {
        Self {
            owner: sync.owner(),
            sync,
            busy: false,
            again: false,
            synced: false,
            error: None,
            waiting: Vec::new(),
            typed: String::new(),
            shown: None,
            question: None,
        }
    }

    /// What removing this account means for syncing.
    pub fn about_removing(&self, account: &mergewell_forge::Account) -> &'static str {
        if self.owner.is_none() {
            ""
        } else if self.sync.is_on(account) {
            " This also turns off login sync on this device."
        } else {
            " It's removed from your other synced devices too."
        }
    }

    pub fn view(&self, github: bool) -> Element<'_, Message> {
        let mut all = column![text("Sync logins").size(18).font(bold())].spacing(10);
        all = match &self.owner {
            Some(owner) => self.view_on(all, owner),
            None => self.view_off(all, github),
        };
        if let Some(e) = &self.error {
            all = all.push(text(e).size(13).style(text::danger));
        }
        if let Some(question) = self.question {
            all = all.push(ask(question));
        }
        container(all)
            .padding(14)
            .width(Fill)
            .style(container::rounded_box)
            .into()
    }

    fn view_off<'a>(&'a self, all: Column<'a>, github: bool) -> Column<'a> {
        let about = format!(
            "Keeps your accounts the same on all your devices. They're encrypted here and saved in a private repository, \"{REPOSITORY}\", on your GitHub account. Only your devices can read them."
        );
        let all = all.push(small(about));
        if !github {
            return all.push(small("Sign in to GitHub above to use this."));
        }
        let joining = !self.busy && !self.typed.trim().is_empty();
        all.push(
            button(text(if self.busy { "Setting up…" } else { "Set up" }))
                .padding([8, 16])
                .on_press_maybe((!self.busy).then(|| SyncMsg::Start(false).into())),
        )
        .push(small(
            "Or enter the code from a device that syncs already (\"Add a device\" there):",
        ))
        .push(
            row![
                text_input("mergewell-sync:…", &self.typed)
                    .secure(true)
                    .on_input(|v| SyncMsg::CodeTyped(v).into())
                    .on_submit_maybe(joining.then(|| SyncMsg::Join.into()))
                    .padding(8)
                    .width(Length::Fixed(420.0)),
                button("Join")
                    .padding([8, 16])
                    .on_press_maybe(joining.then(|| SyncMsg::Join.into())),
            ]
            .spacing(10)
            .align_y(iced::Center),
        )
    }

    fn view_on<'a>(&'a self, mut all: Column<'a>, owner: &'a str) -> Column<'a> {
        let state = match (self.busy, self.synced, &self.error) {
            (true, _, _) => "syncing…",
            (_, _, Some(_)) => "not up to date",
            (_, true, _) => "up to date",
            _ => "not synced yet",
        };
        all = all.push(small(format!(
            "Your logins are encrypted in {owner}/{REPOSITORY} on GitHub: {state}. Accounts you sign in to with your browser are only listed, so each device signs in to those itself."
        )));
        for (i, w) in self.waiting.iter().enumerate() {
            all = all.push(
                row![
                    text(format!(
                        "@{} on {} is signed in on another device.",
                        w.username, w.host
                    ))
                    .size(14)
                    .width(Fill),
                    plain("Sign in here", SyncMsg::SignIn(i)),
                    plain("Remove everywhere", SyncMsg::Forget(i)),
                ]
                .spacing(8)
                .align_y(iced::Center),
            );
        }
        if let Some((_, qr)) = &self.shown {
            all = all.push(
                container(
                    column![
                        // Always dark on white: not every scanner reads the reverse.
                        qr_code(qr).cell_size(5).style(|_| qr_code::Style {
                            cell: iced::Color::BLACK,
                            background: iced::Color::WHITE,
                        }),
                        small(format!(
                            "On the other device, sign in to GitHub as @{owner}, then scan this under Accounts → Sync logins. Don't share it: anyone with this code and access to that repository can read your logins."
                        )),
                        row![
                            plain("Copy as text", SyncMsg::CopyCode),
                            plain("Done", SyncMsg::HideCode),
                        ]
                        .spacing(8),
                    ]
                    .spacing(10),
                )
                .padding(12)
                .style(container::bordered_box),
            );
        }
        let mut actions = row![].spacing(8);
        if self.shown.is_none() {
            actions = actions.push(plain("Add a device", SyncMsg::ShowCode));
        }
        if !self.busy {
            actions = actions
                .push(plain("Sync now", SyncMsg::Now))
                .push(plain("Change the code", SyncMsg::Ask(Question::ChangeCode)))
                .push(plain("Turn off", SyncMsg::Ask(Question::Stop)));
        }
        all.push(actions)
    }
}

type Column<'a> = iced::widget::Column<'a, Message>;

fn small<'a>(words: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(words).size(12).style(text::secondary)
}

fn plain(label: &str, msg: SyncMsg) -> iced::widget::Button<'_, Message> {
    button(text(label).size(13))
        .style(button::secondary)
        .padding([5, 10])
        .on_press(msg.into())
}

fn ask<'a>(question: Question) -> Element<'a, Message> {
    let (words, yes, msg) = match question {
        Question::Stop => (
            "Turn off syncing on this device? Your accounts stay here and on the others.",
            "Turn off",
            SyncMsg::Stop,
        ),
        Question::ChangeCode => (
            "Every other device stops syncing until it gets the new code. Do this if you lost one. It still has the logins it got before: revoke those tokens on their websites.",
            "Change the code",
            SyncMsg::ChangeCode,
        ),
        Question::Replace => (
            "Replace the logins synced before? Devices using them stop syncing until they get the new code.",
            "Replace",
            SyncMsg::Start(true),
        ),
    };
    row![
        text(words).size(13).style(text::danger).width(Fill),
        button(text(yes).size(13))
            .style(button::danger)
            .padding([5, 10])
            .on_press(msg.into()),
        plain("Cancel", SyncMsg::Cancel),
    ]
    .spacing(8)
    .align_y(iced::Center)
    .into()
}

impl From<SyncMsg> for Message {
    fn from(msg: SyncMsg) -> Self {
        SettingsMsg::Sync(msg).into()
    }
}

impl App {
    pub(crate) fn update_sync(&mut self, msg: SyncMsg) -> Task<Message> {
        let ui = &mut self.sync_ui;
        match msg {
            SyncMsg::Start(replace) => {
                let Some(on) = self.accounts.for_host("github.com").cloned() else {
                    return Task::none();
                };
                return ui.prepare(move |sync| sync.start(&on, replace));
            }
            SyncMsg::CodeTyped(v) => {
                ui.typed = v;
                ui.error = None;
            }
            SyncMsg::Join => match SyncCode::parse(&ui.typed) {
                Ok(code) => {
                    let accounts = self.accounts.accounts().to_vec();
                    return ui.prepare(move |sync| sync.join(&code, &accounts));
                }
                Err(e) => ui.error = Some(e.to_string()),
            },
            SyncMsg::ChangeCode => {
                let accounts = self.accounts.accounts().to_vec();
                return ui.prepare(move |sync| sync.change_code(&accounts));
            }
            SyncMsg::Ready(result) => {
                ui.busy = false;
                ui.owner = ui.sync.owner();
                match result {
                    Ok(()) => {
                        ui.typed.clear();
                        return self.sync_logins();
                    }
                    Err(Failure::Already(e)) => {
                        ui.error = Some(e);
                        ui.question = Some(Question::Replace);
                    }
                    Err(Failure::Other(e)) => ui.error = Some(e),
                }
            }
            SyncMsg::Now => return self.sync_logins(),
            SyncMsg::Exchanged(result) => {
                ui.busy = false;
                let done = (*result).and_then(|found| match found {
                    Some(found) => {
                        let done = ui.sync.finish(&mut self.accounts, found);
                        done.map(Some).map_err(|e| e.to_string())
                    }
                    None => Ok(None),
                });
                match done {
                    Ok(Some(done)) => {
                        ui.error = None;
                        ui.synced = true;
                        ui.waiting = done.waiting;
                        if done.changed {
                            self.github = github_client(&self.accounts);
                            sync_git_credentials(&self.accounts);
                            self.my_repos.groups = None;
                            if let Some(ui) = &mut self.accounts_ui {
                                // It's a place in the list, which changed.
                                ui.confirm_remove = None;
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => ui.error = Some(e),
                }
                if std::mem::take(&mut self.sync_ui.again) {
                    return self.sync_logins();
                }
            }
            SyncMsg::ShowCode => {
                let shown = ui.sync.code().map_err(|e| e.to_string()).and_then(|code| {
                    let text = code.to_text();
                    let qr = qr_code::Data::new(&text).map_err(|e| e.to_string())?;
                    Ok((Secret(text), qr))
                });
                match shown {
                    Ok(shown) => ui.shown = Some(shown),
                    Err(e) => ui.error = Some(e),
                }
            }
            SyncMsg::HideCode => ui.shown = None,
            SyncMsg::CopyCode => {
                if let Some((code, _)) = &ui.shown {
                    return iced::clipboard::write(code.0.clone());
                }
            }
            SyncMsg::Ask(question) => ui.question = Some(question),
            SyncMsg::Cancel => ui.question = None,
            SyncMsg::Stop => self.stop_sync(),
            SyncMsg::SignIn(i) => {
                if let (Some(w), Some(form)) = (ui.waiting.get(i), &mut self.accounts_ui)
                    && let Some(provider) = Provider::ALL
                        .into_iter()
                        .find(|p| p.fixed_host() == Some(&w.host) && p.kind() == w.kind)
                    && !form.signing_in
                {
                    form.provider = provider;
                    return self.update(SettingsMsg::OAuthStart.into());
                }
            }
            SyncMsg::Forget(i) => {
                if let Some(waiting) = ui.waiting.get(i).cloned() {
                    match ui.sync.forget(&waiting) {
                        Ok(()) => return self.sync_logins(),
                        Err(e) => ui.error = Some(e.to_string()),
                    }
                }
            }
        }
        Task::none()
    }

    /// Syncs in the background, if that's on. Called whenever the accounts
    /// change here, and when they're about to matter.
    pub(crate) fn sync_logins(&mut self) -> Task<Message> {
        let ui = &mut self.sync_ui;
        if ui.owner.is_none() {
            return Task::none();
        }
        if ui.busy {
            ui.again = true;
            return Task::none();
        }
        ui.busy = true;
        let (sync, accounts) = (ui.sync.clone(), self.accounts.accounts().to_vec());
        Task::perform(
            in_background(move || sync.exchange(&accounts).map_err(|e| e.to_string())),
            |v| SyncMsg::Exchanged(Box::new(v)).into(),
        )
    }

    /// An account was removed here.
    pub(crate) fn account_removed(&mut self, account: &mergewell_forge::Account) -> Task<Message> {
        if self.sync_ui.sync.is_on(account) {
            self.stop_sync();
        }
        self.sync_logins()
    }

    fn stop_sync(&mut self) {
        let stopped = self.sync_ui.sync.stop();
        self.sync_ui = SyncUi::new(self.sync_ui.sync.clone());
        self.sync_ui.error = stopped.err().map(|e| e.to_string());
    }
}

impl SyncUi {
    /// Setting up, joining or changing the code, all of which use the network.
    fn prepare(
        &mut self,
        work: impl FnOnce(&LoginSync) -> Result<(), ForgeError> + Send + 'static,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        self.busy = true;
        self.error = None;
        self.question = None;
        self.shown = None;
        let sync = self.sync.clone();
        Task::perform(
            in_background(move || work(&sync).map_err(Failure::from)),
            |v| SyncMsg::Ready(v).into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountStore, state};

    /// An app with one made-up GitHub account, which has no token anywhere.
    fn app(dir: &std::path::Path, syncing: bool) -> App {
        let accounts = r#"[{"kind":"GitHub","host":"github.com","username":"sync-ui-test"},
            {"kind":"Forgejo","host":"codeberg.org","username":"sync-ui-test"}]"#;
        std::fs::write(dir.join("accounts.json"), accounts).unwrap();
        if syncing {
            let state = r#"{"owner":"sync-ui-test","last":"","here":[]}"#;
            std::fs::write(dir.join("sync.json"), state).unwrap();
        }
        let mut app = App::new(
            AccountStore::load(dir.join("accounts.json")),
            state::AppState::load(dir.join("state.json")),
        );
        let _ = app.update(SettingsMsg::ShowAccounts.into());
        app
    }

    fn shows(app: &App, words: &str) -> bool {
        iced_test::simulator(app.view()).find(words).is_ok()
    }

    #[test]
    fn offers_what_fits() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), false);
        assert!(shows(&app, "Set up") && shows(&app, "Join"));
        assert!(!shows(&app, "Turn off"));

        let _ = app.update(SyncMsg::CodeTyped("hello".into()).into());
        let _ = app.update(SyncMsg::Join.into());
        assert!(shows(&app, "That isn't a Mergewell sync code."));
        assert!(!app.sync_ui.busy);

        // Logins that are there already aren't replaced without asking.
        let there = Failure::Already("They're there.".into());
        let _ = app.update(SyncMsg::Ready(Err(there)).into());
        assert!(shows(&app, "They're there.") && shows(&app, "Replace"));
    }

    #[test]
    fn says_what_removing_an_account_does() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), true);
        // Opening Accounts started a sync, and another has to wait for it.
        assert!(app.sync_ui.busy);
        let _ = app.update(SyncMsg::Now.into());
        assert!(app.sync_ui.again);
        app.sync_ui.again = false;
        let failed = Box::new(Err("No network.".to_string()));
        let _ = app.update(SyncMsg::Exchanged(failed).into());
        assert!(shows(&app, "No network.") && shows(&app, "Turn off"));

        let removing = |i| SettingsMsg::RemoveAccountStart(i).into();
        let ask = "Remove this account and delete its token?";
        let _ = app.update(removing(0));
        let here = format!("{ask} This also turns off login sync on this device.");
        assert!(shows(&app, &here));
        let _ = app.update(removing(1));
        let everywhere = format!("{ask} It's removed from your other synced devices too.");
        assert!(shows(&app, &everywhere));
    }
}
