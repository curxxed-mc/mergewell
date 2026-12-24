//! The Accounts screen: signed-in forge accounts, adding one with a
//! personal access token (or the GitHub CLI's login), and removing them.

use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_input};
use iced::{Element, Fill, Length};
use mergewell_forge::accounts::{self, TokenStorage};
use mergewell_forge::{Account, ForgeKind};

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mergewell_forge::oauth::{self, DeviceCode};

use crate::SettingsMsg;
use crate::sync_ui::SyncUi;
use crate::{Message, bold};

/// Where an account lives, as offered in the "Add account" form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    GitLab,
    Codeberg,
    GitLabSelfHosted,
    ForgejoSelfHosted,
}

impl Provider {
    pub const ALL: [Provider; 5] = [
        Provider::GitHub,
        Provider::GitLab,
        Provider::Codeberg,
        Provider::GitLabSelfHosted,
        Provider::ForgejoSelfHosted,
    ];

    pub fn kind(self) -> ForgeKind {
        match self {
            Provider::GitHub => ForgeKind::GitHub,
            Provider::GitLab | Provider::GitLabSelfHosted => ForgeKind::GitLab,
            Provider::Codeberg | Provider::ForgejoSelfHosted => ForgeKind::Forgejo,
        }
    }

    /// The host for public instances; `None` means the user types it.
    pub fn fixed_host(self) -> Option<&'static str> {
        match self {
            Provider::GitHub => Some("github.com"),
            Provider::GitLab => Some("gitlab.com"),
            Provider::Codeberg => Some("codeberg.org"),
            _ => None,
        }
    }
}

impl std::fmt::Display for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Provider::GitHub => "GitHub",
            Provider::GitLab => "GitLab.com",
            Provider::Codeberg => "Codeberg",
            Provider::GitLabSelfHosted => "GitLab (self-hosted)",
            Provider::ForgejoSelfHosted => "Forgejo / Gitea (self-hosted)",
        })
    }
}

/// A token that doesn't show up in debug output or logs.
#[derive(Clone)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// State of the Accounts screen.
#[derive(Debug, Clone)]
pub struct AccountsUi {
    pub provider: Provider,
    pub host: String,
    pub token: String,
    pub error: Option<String>,
    pub signing_in: bool,
    /// Index of the account whose removal is being confirmed.
    pub confirm_remove: Option<usize>,
    /// Whether `gh` has a login we can import.
    pub gh_available: bool,
    /// A browser sign-in in progress: the code the user approves.
    pub device: Option<DeviceCode>,
    /// Set to stop waiting for a browser sign-in.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for AccountsUi {
    fn default() -> Self {
        Self {
            provider: Provider::GitHub,
            host: String::new(),
            token: String::new(),
            error: None,
            signing_in: false,
            confirm_remove: None,
            gh_available: false,
            device: None,
            cancel: None,
        }
    }
}

impl AccountsUi {
    /// The host the form currently points at.
    pub fn host(&self) -> String {
        self.provider
            .fixed_host()
            .map(str::to_string)
            .unwrap_or_else(|| accounts::normalize_host(&self.host))
    }

    pub fn view<'a>(&'a self, accounts: &'a [Account], sync: &'a SyncUi) -> Element<'a, Message> {
        let storage = match accounts::token_storage() {
            TokenStorage::SystemKeyring => "Tokens are stored in your system keyring.".to_string(),
            TokenStorage::File(path) => format!(
                "Tokens are stored in {} (readable only by you). Turn on KDE Wallet to keep them in your keyring instead.",
                path.display()
            ),
        };

        let header = text(storage).size(12).style(text::secondary);

        let list: Element<'a, Message> = if accounts.is_empty() {
            text("No accounts yet. Add one below to browse private repos and raise rate limits.")
                .size(14)
                .into()
        } else {
            column(accounts.iter().enumerate().map(|(i, a)| {
                let actions: Element<'a, Message> = if self.confirm_remove == Some(i) {
                    row![
                        text(format!(
                            "Remove this account and delete its token?{}",
                            sync.about_removing(a)
                        ))
                        .size(13)
                        .style(text::danger),
                        button(text("Remove").size(13))
                            .style(button::danger)
                            .padding([5, 10])
                            .on_press(Message::Settings(SettingsMsg::RemoveAccountConfirm(i))),
                        button(text("Cancel").size(13))
                            .style(button::secondary)
                            .padding([5, 10])
                            .on_press(Message::Settings(SettingsMsg::RemoveAccountCancel)),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .into()
                } else {
                    button(text("Remove").size(13))
                        .style(button::secondary)
                        .padding([5, 10])
                        .on_press(Message::Settings(SettingsMsg::RemoveAccountStart(i)))
                        .into()
                };
                container(
                    row![
                        column![
                            text(format!("@{}", a.username)).size(15).font(bold()),
                            text(format!(
                                "{}  ·  {}{}",
                                a.kind,
                                a.host,
                                if a.method == accounts::SignInMethod::Browser {
                                    "  ·  signed in with browser"
                                } else {
                                    "  ·  access token"
                                }
                            ))
                            .size(12)
                            .style(text::secondary),
                        ]
                        .spacing(2)
                        .width(Fill),
                        actions,
                    ]
                    .spacing(8)
                    .align_y(iced::Center),
                )
                .padding(10)
                .style(container::rounded_box)
                .into()
            }))
            .spacing(6)
            .into()
        };

        let host_input: Element<'a, Message> = match self.provider.fixed_host() {
            Some(host) => text(host).size(14).into(),
            None => text_input("git.example.org", &self.host)
                .on_input(|v| SettingsMsg::AccountHostChanged(v).into())
                .padding(8)
                .width(Length::Fixed(260.0))
                .into(),
        };
        let can_sign_in =
            !self.signing_in && !self.token.trim().is_empty() && !self.host().is_empty();

        // Browser sign-in, where Mergewell has an app registered.
        let browser: Option<Element<'a, Message>> =
            oauth::app_for(self.provider.kind(), &self.host()).map(|_| {
                let site = self.provider.to_string();
                match &self.device {
                    Some(code) => container(
                        column![
                            text(format!("Enter this code on {}:", code.app.host)).size(14),
                            text(&code.user_code).size(28).font(bold()),
                            row![
                                button(
                                    text(format!("Copy code and open {}", code.app.host)).size(13)
                                )
                                .padding([6, 12])
                                .on_press(Message::Settings(SettingsMsg::OAuthOpen)),
                                button(text("Cancel").size(13))
                                    .style(button::secondary)
                                    .padding([6, 12])
                                    .on_press(Message::Settings(SettingsMsg::OAuthCancel)),
                            ]
                            .spacing(8),
                            text("Waiting for you to approve Mergewell in the browser…")
                                .size(12)
                                .style(text::secondary),
                        ]
                        .spacing(8),
                    )
                    .padding(12)
                    .style(container::bordered_box)
                    .into(),
                    None => row![
                        button(text(format!("Sign in with {site}")))
                            .padding([8, 16])
                            .on_press_maybe(
                                (!self.signing_in)
                                    .then_some(Message::Settings(SettingsMsg::OAuthStart))
                            ),
                        text("Opens your browser to approve Mergewell. No token to create.")
                            .size(12)
                            .style(text::secondary),
                    ]
                    .spacing(10)
                    .align_y(iced::Center)
                    .into(),
                }
            });

        let mut form = column![
            text("Add account").size(18).font(bold()),
            row![
                pick_list(Provider::ALL, Some(self.provider), |v| {
                    SettingsMsg::ProviderPicked(v).into()
                })
                .padding([6, 10]),
                host_input,
            ]
            .spacing(10)
            .align_y(iced::Center),
        ]
        .spacing(10);
        if let Some(b) = browser {
            form = form.push(b).push(
                text("Or use a personal access token:")
                    .size(12)
                    .style(text::secondary),
            );
        }
        for row_el in [
            row![
                button(text("Create a token").size(13))
                    .style(button::secondary)
                    .padding([5, 10])
                    .on_press_maybe(
                        (!self.host().is_empty())
                            .then_some(Message::Settings(SettingsMsg::OpenTokenPage))
                    ),
                text(accounts::token_hint(self.provider.kind()))
                    .size(12)
                    .style(text::secondary),
            ]
            .spacing(10)
            .align_y(iced::Center),
            row![
                text_input("Paste the token here", &self.token)
                    .secure(true)
                    .on_input(|v| SettingsMsg::AccountTokenChanged(v).into())
                    .on_submit_maybe(can_sign_in.then_some(Message::Settings(SettingsMsg::SignIn)))
                    .padding(8)
                    .width(Length::Fixed(420.0)),
                button(text(if self.signing_in {
                    "Checking…"
                } else {
                    "Sign in"
                }))
                .padding([8, 16])
                .on_press_maybe(can_sign_in.then_some(Message::Settings(SettingsMsg::SignIn))),
            ]
            .spacing(10)
            .align_y(iced::Center),
        ] {
            form = form.push(row_el);
        }
        if let Some(e) = &self.error {
            form = form.push(text(e).size(13).style(text::danger));
        }

        let has_github = accounts.iter().any(|a| a.host == "github.com");
        if self.gh_available && !has_github {
            form = form.push(
                row![
                    text("You're signed in to the GitHub CLI.").size(13),
                    button(text("Use that login").size(13))
                        .style(button::secondary)
                        .padding([5, 10])
                        .on_press_maybe(
                            (!self.signing_in)
                                .then_some(Message::Settings(SettingsMsg::ImportGhCli))
                        ),
                ]
                .spacing(10)
                .align_y(iced::Center),
            );
        }

        scrollable(
            column![
                header,
                list,
                container(form).padding(14).style(container::rounded_box),
                sync.view(has_github),
            ]
            .spacing(16),
        )
        .height(Fill)
        .into()
    }
}
