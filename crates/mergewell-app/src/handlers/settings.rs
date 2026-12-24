//! Settings: appearance (themes, code colours) and accounts (sign-in, tokens).

use iced::Task;
use mergewell_forge::Account;

use crate::accounts_ui::{AccountsUi, Provider, Secret};
use crate::sync_ui::SyncMsg;
use crate::{
    App, Message, github_client, highlight, in_background, settings, sync_git_credentials,
};

/// Settings: appearance (themes, code colours) and accounts (sign-in, tokens).
#[derive(Debug, Clone)]
pub enum SettingsMsg {
    /// Opens Settings at Accounts.
    ShowAccounts,
    /// Opens Settings at the last section shown.
    ShowSettings,
    /// Opens Settings at the keyboard shortcut list.
    ShowShortcuts,
    /// Closes Settings.
    HideAccounts,
    SettingsTabPicked(settings::SettingsTab),
    /// A theme name, or `None` to follow the system.
    ThemePicked(Option<String>),
    /// A code colour scheme, or `None` to match the theme.
    CodeThemePicked(Option<String>),
    SystemTheme(iced::theme::Mode),
    ProviderPicked(Provider),
    AccountHostChanged(String),
    AccountTokenChanged(String),
    OpenTokenPage,
    SignIn,
    ImportGhCli,
    SignedIn(Result<(Account, Secret), String>),
    RemoveAccountStart(usize),
    RemoveAccountConfirm(usize),
    RemoveAccountCancel,
    OAuthStart,
    OAuthCode(Result<mergewell_forge::oauth::DeviceCode, String>),
    OAuthOpen,
    OAuthCancel,
    /// The background renewal job refreshed one or more tokens.
    TokensRefreshed,
    /// Syncing logins with other devices.
    Sync(SyncMsg),
}

impl From<SettingsMsg> for Message {
    fn from(msg: SettingsMsg) -> Self {
        Message::Settings(msg)
    }
}

impl App {
    pub(crate) fn update_settings(&mut self, msg: SettingsMsg) -> Task<Message> {
        match msg {
            SettingsMsg::Sync(msg) => return self.update_sync(msg),
            SettingsMsg::ShowAccounts | SettingsMsg::ShowSettings | SettingsMsg::ShowShortcuts => {
                match msg {
                    SettingsMsg::ShowAccounts => {
                        self.settings_tab = settings::SettingsTab::Accounts
                    }
                    SettingsMsg::ShowShortcuts => {
                        self.settings_tab = settings::SettingsTab::Shortcuts;
                    }
                    _ => {}
                }
                self.my_repos.visible = false;
                self.launcher_open = false;
                self.menu_open = false;
                self.accounts_ui = Some(AccountsUi {
                    gh_available: mergewell_forge::github::gh_cli_token().is_some(),
                    ..AccountsUi::default()
                });
                return self.sync_logins();
            }
            SettingsMsg::SettingsTabPicked(tab) => self.settings_tab = tab,
            SettingsMsg::ThemePicked(theme) => {
                self.state.set_theme(theme);
                self.apply_theme();
            }
            SettingsMsg::CodeThemePicked(scheme) => {
                self.state.set_code_theme(scheme);
                self.apply_theme();
            }
            SettingsMsg::SystemTheme(mode) => {
                self.system_mode = mode;
                self.apply_theme();
            }
            SettingsMsg::HideAccounts => self.accounts_ui = None,
            SettingsMsg::ProviderPicked(p) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.provider = p;
                    ui.error = None;
                }
            }
            SettingsMsg::AccountHostChanged(v) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.host = v;
                    ui.error = None;
                }
            }
            SettingsMsg::AccountTokenChanged(v) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.token = v;
                    ui.error = None;
                }
            }
            SettingsMsg::OpenTokenPage => {
                if let Some(ui) = &self.accounts_ui {
                    let url = mergewell_forge::accounts::token_page(ui.provider.kind(), &ui.host());
                    return self.update(Message::OpenWeb(url));
                }
            }
            SettingsMsg::SignIn => {
                if let Some(ui) = &mut self.accounts_ui {
                    let (kind, host, token) =
                        (ui.provider.kind(), ui.host(), ui.token.trim().to_string());
                    ui.signing_in = true;
                    ui.error = None;
                    return Task::perform(
                        in_background(move || {
                            mergewell_forge::accounts::verify_token(kind, &host, &token)
                                .map(|account| (account, Secret(token)))
                                .map_err(|e| e.to_string())
                        }),
                        |v| SettingsMsg::SignedIn(v).into(),
                    );
                }
            }
            SettingsMsg::ImportGhCli => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.signing_in = true;
                    ui.error = None;
                    return Task::perform(
                        in_background(|| {
                            let token = mergewell_forge::github::gh_cli_token()
                                .ok_or("The GitHub CLI isn't signed in.")?;
                            mergewell_forge::accounts::verify_token(
                                mergewell_forge::ForgeKind::GitHub,
                                "github.com",
                                &token,
                            )
                            .map(|account| (account, Secret(token)))
                            .map_err(|e| e.to_string())
                        }),
                        |v| SettingsMsg::SignedIn(v).into(),
                    );
                }
            }
            SettingsMsg::OAuthStart => {
                if let Some(ui) = &mut self.accounts_ui
                    && let Some(app) =
                        mergewell_forge::oauth::app_for(ui.provider.kind(), &ui.host())
                {
                    ui.signing_in = true;
                    ui.error = None;
                    return Task::perform(
                        in_background(move || {
                            mergewell_forge::oauth::start_device_flow(app)
                                .map_err(|e| e.to_string())
                        }),
                        |v| SettingsMsg::OAuthCode(v).into(),
                    );
                }
            }
            SettingsMsg::OAuthCode(result) => {
                let Some(ui) = &mut self.accounts_ui else {
                    return Task::none();
                };
                match result {
                    Ok(code) => {
                        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        ui.device = Some(code.clone());
                        ui.cancel = Some(cancel.clone());
                        let wait = Task::perform(
                            in_background(move || {
                                let token = mergewell_forge::oauth::wait_for_token(&code, &cancel)
                                    .map_err(|e| e.to_string())?;
                                let mut account = mergewell_forge::accounts::verify_token(
                                    code.app.kind,
                                    code.app.host,
                                    &token.access_token,
                                )
                                .map_err(|e| e.to_string())?;
                                account.method = mergewell_forge::accounts::SignInMethod::Browser;
                                let secret = token.to_secret();
                                Ok((account, Secret(secret)))
                            }),
                            |v| SettingsMsg::SignedIn(v).into(),
                        );
                        // Copy the code and open the approval page straight away.
                        return Task::batch([
                            self.update(Message::Settings(SettingsMsg::OAuthOpen)),
                            wait,
                        ]);
                    }
                    Err(e) => {
                        ui.signing_in = false;
                        ui.error = Some(format!("Couldn't start signing in: {e}"));
                    }
                }
            }
            SettingsMsg::OAuthOpen => {
                if let Some(code) = self.accounts_ui.as_ref().and_then(|ui| ui.device.clone()) {
                    let open = self.update(Message::OpenWeb(code.browser_url().to_string()));
                    return Task::batch([iced::clipboard::write(code.user_code), open]);
                }
            }
            SettingsMsg::OAuthCancel => {
                if let Some(ui) = &mut self.accounts_ui {
                    if let Some(cancel) = ui.cancel.take() {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    ui.device = None;
                    ui.signing_in = false;
                }
            }
            SettingsMsg::TokensRefreshed => {
                sync_git_credentials(&self.accounts);
                self.github = github_client(&self.accounts);
            }
            SettingsMsg::SignedIn(result) => {
                // A cancelled browser sign-in finishing late: ignore it.
                if let (Err(e), Some(ui)) = (&result, &self.accounts_ui)
                    && e.contains("cancelled")
                    && ui.device.is_none()
                {
                    return Task::none();
                }
                if let Some(ui) = &mut self.accounts_ui {
                    ui.device = None;
                    ui.cancel = None;
                }
                let saved = result.and_then(|(account, token)| {
                    self.accounts
                        .add(account.clone(), &token.0)
                        .map(|()| account)
                        .map_err(|e| e.to_string())
                });
                if let Some(ui) = &mut self.accounts_ui {
                    ui.signing_in = false;
                    match saved {
                        Ok(account) => {
                            ui.token.clear();
                            ui.host.clear();
                            self.notice = Some(format!(
                                "Signed in to {} as @{}.",
                                account.host, account.username
                            ));
                            self.github = github_client(&self.accounts);
                            sync_git_credentials(&self.accounts);
                            self.my_repos.groups = None;
                            return self.sync_logins();
                        }
                        Err(e) => ui.error = Some(format!("Couldn't sign in: {e}")),
                    }
                }
            }
            SettingsMsg::RemoveAccountStart(i) => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.confirm_remove = Some(i);
                }
            }
            SettingsMsg::RemoveAccountCancel => {
                if let Some(ui) = &mut self.accounts_ui {
                    ui.confirm_remove = None;
                }
            }
            SettingsMsg::RemoveAccountConfirm(i) => {
                let mut sync = Task::none();
                if let Some(account) = self.accounts.accounts().get(i).cloned() {
                    match self.accounts.remove(&account) {
                        Ok(()) => {
                            self.notice = Some(format!(
                                "Removed @{} on {}.",
                                account.username, account.host
                            ));
                            self.github = github_client(&self.accounts);
                            sync_git_credentials(&self.accounts);
                            self.my_repos.groups = None;
                            sync = self.account_removed(&account);
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
                if let Some(ui) = &mut self.accounts_ui {
                    ui.confirm_remove = None;
                }
                return sync;
            }
        }
        Task::none()
    }
}

impl App {
    /// The saved theme, or light/dark following the desktop.
    pub(crate) fn theme(&self) -> iced::Theme {
        self.state
            .theme
            .as_deref()
            .and_then(settings::theme_named)
            .unwrap_or(match self.system_mode {
                iced::theme::Mode::Light => iced::Theme::Light,
                _ => iced::Theme::Dark,
            })
    }

    /// Points code colouring at the chosen scheme (or the theme's default)
    /// and the theme's background, so colours are checked against it.
    pub(crate) fn apply_theme(&self) {
        let theme = self.theme();
        let scheme =
            self.state
                .code_theme
                .as_deref()
                .unwrap_or(if theme.extended_palette().is_dark {
                    highlight::DEFAULT_DARK_SCHEME
                } else {
                    highlight::DEFAULT_LIGHT_SCHEME
                });
        highlight::configure(scheme, theme.palette().background);
    }
}
