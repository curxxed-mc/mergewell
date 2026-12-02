//! Looking around a repo: tabs, files, commits, and a browsed repo's branches.

use iced::Task;
use mergewell_core::Repository;
use mergewell_forge::FileContent;

use crate::browser::{Browser, Tab};
use crate::remote::BranchContent;
use crate::{App, Message, View, in_background, remote};

/// Looking around a repo: tabs, files, commits, and a browsed repo's branches.
#[derive(Debug, Clone)]
pub enum BrowseMsg {
    BranchSelected(String),
    BranchSearch(String),
    BranchSearchResults(String, Result<Vec<String>, String>),
    BranchLoaded(Result<Box<BranchContent>, String>),
    TabSelected(Tab),
    OpenDir(String),
    OpenFile(String),
    FileLoaded(String, Result<FileContent, String>),
    CloseFile,
    OpenCommit(String),
    CommitLoaded(String, Result<mergewell_core::CommitDetail, String>),
    CloseCommit,
    /// Open a commit from another tab.
    ShowCommit(String),
    SelectDiffFile(usize),
}

impl From<BrowseMsg> for Message {
    fn from(msg: BrowseMsg) -> Self {
        Message::Browse(msg)
    }
}

impl App {
    pub(crate) fn update_browse(&mut self, msg: BrowseMsg) -> Task<Message> {
        match msg {
            BrowseMsg::BranchSelected(branch) => {
                if let View::Remote(repo) = &mut self.view
                    && repo.select_branch(branch.clone())
                    && let Some((client, forge)) = repo.loader()
                {
                    return Task::perform(
                        in_background(move || {
                            remote::load_branch(&client, &forge, &branch).map(Box::new)
                        }),
                        |v| BrowseMsg::BranchLoaded(v).into(),
                    );
                }
            }
            BrowseMsg::BranchSearch(query) => {
                if let View::Remote(repo) = &mut self.view
                    && repo.set_branch_query(query.clone())
                    && let Some((client, forge)) = repo.loader()
                {
                    let q = query.trim().to_string();
                    return Task::perform(
                        in_background(move || {
                            let found = client
                                .search_branches(&forge, &q)
                                .map_err(|e| e.to_string());
                            (query, found)
                        }),
                        |(query, found)| {
                            Message::Browse(BrowseMsg::BranchSearchResults(query, found))
                        },
                    );
                }
            }
            BrowseMsg::BranchSearchResults(query, found) => {
                // Search failures aren't worth an error banner: the listed
                // branches still work.
                if let (View::Remote(repo), Ok(found)) = (&mut self.view, found) {
                    repo.add_search_results(&query, found);
                }
            }
            BrowseMsg::BranchLoaded(result) => match result {
                Ok(content) => {
                    if let View::Remote(repo) = &mut self.view {
                        repo.branch_loaded(*content);
                    }
                }
                Err(e) => self.error = Some(e),
            },
            BrowseMsg::TabSelected(tab) => {
                match &mut self.view {
                    View::Local(repo) => repo.set_tab(tab),
                    View::Remote(repo) => repo.set_tab(tab),
                    View::Empty => {}
                }
                if tab == Tab::PullRequests && self.prs.list.is_none() && !self.prs.loading {
                    return self.load_prs();
                }
            }
            BrowseMsg::OpenDir(dir) => {
                if let Some(browser) = self.browser_mut() {
                    browser.open_dir(dir);
                }
            }
            BrowseMsg::OpenFile(path) => match &mut self.view {
                // On disk: read the file directly.
                View::Local(repo) => repo.open_file(path),
                // Browsing: download it from the forge.
                View::Remote(repo) => {
                    if let (Some((client, forge)), Some(branch)) =
                        (repo.loader(), repo.branch().map(str::to_string))
                        && let Some(size) =
                            repo.browser_mut().and_then(|b| b.start_file(path.clone()))
                    {
                        return Task::perform(
                            in_background(move || {
                                let result = client
                                    .file(&forge, &branch, &path, size)
                                    .map_err(|e| e.to_string());
                                (path, result)
                            }),
                            |(path, result)| Message::Browse(BrowseMsg::FileLoaded(path, result)),
                        );
                    }
                }
                View::Empty => {}
            },
            BrowseMsg::FileLoaded(path, result) => {
                let failed = result.as_ref().err().cloned();
                if let Some(browser) = self.browser_mut() {
                    match result {
                        Ok(content) => browser.file_loaded(&path, content),
                        Err(_) => browser.close_file(),
                    }
                }
                if failed.is_some() {
                    self.error = failed;
                }
            }
            BrowseMsg::CloseFile => {
                if let Some(browser) = self.browser_mut() {
                    browser.close_file();
                }
            }
            BrowseMsg::OpenCommit(sha) => {
                if !self
                    .browser_mut()
                    .is_some_and(|b| b.start_commit(sha.clone()))
                {
                    return Task::none();
                }
                match &self.view {
                    // On disk: `git show`.
                    View::Local(repo) => {
                        let workdir = repo.workdir.clone();
                        return Task::perform(
                            in_background(move || {
                                let result = Repository::discover(&workdir)
                                    .and_then(|r| r.commit_detail(&sha))
                                    .map_err(|e| e.to_string());
                                (sha, result)
                            }),
                            |(sha, result)| Message::Browse(BrowseMsg::CommitLoaded(sha, result)),
                        );
                    }
                    // Browsing: one API request.
                    View::Remote(repo) => {
                        if let Some((client, forge)) = repo.loader() {
                            return Task::perform(
                                in_background(move || {
                                    let result =
                                        client.commit(&forge, &sha).map_err(|e| e.to_string());
                                    (sha, result)
                                }),
                                |(sha, result)| {
                                    Message::Browse(BrowseMsg::CommitLoaded(sha, result))
                                },
                            );
                        }
                    }
                    View::Empty => {}
                }
            }
            BrowseMsg::CommitLoaded(sha, result) => match result {
                Ok(detail) => {
                    if let Some(browser) = self.browser_mut() {
                        browser.commit_loaded(&sha, detail);
                    }
                }
                Err(e) => {
                    self.error = Some(e);
                    if let Some(browser) = self.browser_mut() {
                        browser.close_commit();
                    }
                }
            },
            BrowseMsg::ShowCommit(sha) => {
                let tab = self.update(BrowseMsg::TabSelected(Tab::Commits).into());
                let open = self.update(BrowseMsg::OpenCommit(sha).into());
                return Task::batch([tab, open]);
            }
            BrowseMsg::CloseCommit => {
                if let Some(browser) = self.browser_mut() {
                    browser.close_commit();
                }
            }
            BrowseMsg::SelectDiffFile(index) => {
                if let Some(browser) = self.browser_mut() {
                    browser.select_diff_file(index);
                }
            }
        }
        Task::none()
    }
}

impl App {
    /// The Files/Commits browser of whatever is open.
    pub(crate) fn browser_mut(&mut self) -> Option<&mut Browser> {
        match &mut self.view {
            View::Local(repo) => Some(repo.browser_mut()),
            View::Remote(repo) => repo.browser_mut(),
            View::Empty => None,
        }
    }
}
