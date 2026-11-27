//! The Your repositories screen.

use iced::Task;

use crate::{App, Message, in_background, my_repos};

/// The Your repositories screen.
#[derive(Debug, Clone)]
pub enum MyReposMsg {
    ShowMyRepos,
    HideMyRepos,
    ReloadMyRepos,
    MyReposLoaded(Vec<my_repos::RepoGroup>),
    MyReposFilter(String),
}

impl From<MyReposMsg> for Message {
    fn from(msg: MyReposMsg) -> Self {
        Message::MyRepos(msg)
    }
}

impl App {
    pub(crate) fn update_my_repos(&mut self, msg: MyReposMsg) -> Task<Message> {
        match msg {
            MyReposMsg::ShowMyRepos => {
                self.accounts_ui = None;
                self.launcher_open = false;
                self.my_repos.visible = true;
                if self.my_repos.groups.is_none() {
                    return self.load_my_repos();
                }
            }
            MyReposMsg::HideMyRepos => self.my_repos.visible = false,
            MyReposMsg::ReloadMyRepos => return self.load_my_repos(),
            MyReposMsg::MyReposLoaded(groups) => {
                self.my_repos.loading = false;
                self.my_repos.groups = Some(groups);
            }
            MyReposMsg::MyReposFilter(filter) => self.my_repos.filter = filter,
        }
        Task::none()
    }
}

impl App {
    /// Lists every signed-in account's repositories in the background.
    pub(crate) fn load_my_repos(&mut self) -> Task<Message> {
        if self.my_repos.loading {
            return Task::none();
        }
        self.my_repos.loading = true;
        let accounts = self.accounts.accounts().to_vec();
        Task::perform(in_background(move || my_repos::load(accounts)), |v| {
            MyReposMsg::MyReposLoaded(v).into()
        })
    }
}
