//! The "Your repositories" screen: every repo your signed-in accounts can
//! reach, filterable, with Browse and Clone (or Open, if it's already in
//! the clone folder) on each.

use std::path::Path;

use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Element, Fill};
use mergewell_forge::{Account, AccountRepo, ForgeClient};

use crate::{LauncherMsg, MyReposMsg};
use crate::{Message, bold};

/// One account's repos, or why they couldn't be listed.
#[derive(Debug, Clone)]
pub struct RepoGroup {
    /// e.g. `@octocat on github.com`.
    pub label: String,
    pub repos: Result<Vec<AccountRepo>, String>,
}

#[derive(Debug, Default)]
pub struct MyRepos {
    pub visible: bool,
    pub loading: bool,
    pub filter: String,
    /// `None` until loaded, and again after accounts change.
    pub groups: Option<Vec<RepoGroup>>,
}

/// Lists each account's repos, one after another. Blocking: run it off the
/// UI thread.
pub fn load(accounts: Vec<Account>) -> Vec<RepoGroup> {
    accounts
        .into_iter()
        .map(|a| {
            let label = format!("@{} on {}", a.username, a.host);
            let repos = a.token().map_err(|e| e.to_string()).and_then(|token| {
                ForgeClient::new(a.kind, &a.host, Some(token))
                    .my_repositories()
                    .map_err(|e| e.to_string())
            });
            RepoGroup { label, repos }
        })
        .collect()
}

/// Whether `repo` matches every word of the filter, in its name or description.
fn matches(repo: &AccountRepo, filter: &str) -> bool {
    let name = repo.full_name.to_lowercase();
    let desc = repo.description.as_deref().unwrap_or("").to_lowercase();
    filter
        .to_lowercase()
        .split_whitespace()
        .all(|word| name.contains(word) || desc.contains(word))
}

impl MyRepos {
    /// `clone_dir` is the expanded clone folder, to spot repos already there.
    pub fn view<'a>(&'a self, idle: bool, clone_dir: &Path) -> Element<'a, Message> {
        let header = row![
            text("Your repositories").size(24).font(bold()).width(Fill),
            button("Reload")
                .style(button::secondary)
                .on_press_maybe(
                    (!self.loading).then_some(Message::MyRepos(MyReposMsg::ReloadMyRepos))
                )
                .padding([8, 16]),
            button("Done")
                .on_press(Message::MyRepos(MyReposMsg::HideMyRepos))
                .padding([8, 16]),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let filter = text_input("Filter by name or description", &self.filter)
            .on_input(|v| MyReposMsg::MyReposFilter(v).into())
            .padding(8);

        let body: Element<'a, Message> = match &self.groups {
            None if self.loading => text("Loading your repositories…").size(14).into(),
            None => text("Sign in to an account to see your repositories.")
                .size(14)
                .into(),
            Some(groups) if groups.is_empty() => {
                text("Sign in to an account to see your repositories.")
                    .size(14)
                    .into()
            }
            Some(groups) => scrollable(
                column(groups.iter().map(|g| self.group_view(g, idle, clone_dir)))
                    .spacing(18)
                    .padding([0, 12]),
            )
            .height(Fill)
            .into(),
        };

        column![header, filter, body].spacing(12).into()
    }

    fn group_view<'a>(
        &'a self,
        group: &'a RepoGroup,
        idle: bool,
        clone_dir: &Path,
    ) -> Element<'a, Message> {
        let repos = match &group.repos {
            Err(e) => {
                return column![
                    text(&group.label).size(15).font(bold()),
                    text(format!("Couldn't list repositories: {e}"))
                        .size(13)
                        .style(text::danger),
                ]
                .spacing(6)
                .into();
            }
            Ok(repos) => repos,
        };
        let shown: Vec<&AccountRepo> = repos.iter().filter(|r| matches(r, &self.filter)).collect();
        let count = if shown.len() == repos.len() {
            format!("{}", repos.len())
        } else {
            format!("{} of {}", shown.len(), repos.len())
        };
        let heading = row![
            text(&group.label).size(15).font(bold()),
            text(count).size(13).style(text::secondary),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let list: Element<'a, Message> = if repos.is_empty() {
            text("No repositories on this account.").size(13).into()
        } else if shown.is_empty() {
            text("Nothing matches the filter.").size(13).into()
        } else {
            column(shown.into_iter().map(|r| repo_row(r, idle, clone_dir)))
                .spacing(4)
                .into()
        };
        column![heading, list].spacing(8).into()
    }
}

fn repo_row<'a>(repo: &'a AccountRepo, idle: bool, clone_dir: &Path) -> Element<'a, Message> {
    let on_disk = mergewell_core::repo_name_from_url(&repo.clone_url)
        .is_some_and(|name| clone_dir.join(name).join(".git").exists());

    let mut title = row![text(&repo.full_name).size(14).font(bold())]
        .spacing(8)
        .align_y(iced::Center);
    if repo.private {
        title = title.push(text("private").size(11).style(text::secondary));
    }
    if on_disk {
        title = title.push(text("on disk").size(11).style(text::success));
    }
    let mut info = column![title].spacing(2).width(Fill);
    if let Some(desc) = &repo.description {
        info = info.push(text(desc).size(12).style(text::secondary));
    }
    if let Some(date) = repo.updated_at.get(..10) {
        info = info.push(
            text(format!("Updated {date}"))
                .size(11)
                .style(text::secondary),
        );
    }

    let small = |label: &'static str, msg: Message| {
        button(text(label).size(13))
            .padding([5, 12])
            .on_press_maybe(idle.then_some(msg))
    };
    let actions = row![
        small(
            "Browse",
            Message::Launcher(LauncherMsg::BrowseUrl(repo.web_url.clone()))
        )
        .style(button::secondary),
        small(
            if on_disk { "Open" } else { "Clone" },
            Message::Launcher(LauncherMsg::CloneUrl(repo.clone_url.clone()))
        ),
    ]
    .spacing(6);

    container(
        row![info, Space::new().width(8), actions]
            .spacing(8)
            .align_y(iced::Center),
    )
    .padding(10)
    .width(Fill)
    .style(container::rounded_box)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str, desc: Option<&str>) -> AccountRepo {
        AccountRepo {
            full_name: name.into(),
            description: desc.map(Into::into),
            private: false,
            clone_url: format!("https://example.org/{name}.git"),
            web_url: format!("https://example.org/{name}"),
            updated_at: String::new(),
        }
    }

    #[test]
    fn filter_matches_all_words_in_name_or_description() {
        let r = repo("me/mergewell", Some("A Rust Git client"));
        assert!(matches(&r, ""));
        assert!(matches(&r, "MERGE"));
        assert!(matches(&r, "rust client"));
        assert!(matches(&r, "merge git"));
        assert!(!matches(&r, "merge python"));
        assert!(!matches(&repo("me/other", None), "rust"));
    }
}
