//! Browsing a repository on its forge without cloning it.

use iced::widget::{Space, button, column, combo_box, row, text};
use iced::{Element, Fill};
use mergewell_core::{list_remote_branches, normalize_clone_url};
use mergewell_forge::{FileContent, ForgeClient, RepoInfo, RepoRef};

use crate::Message;
use crate::browser::{Browser, CommitLinks, CommitsExtras, Tab, tab_button, tab_strip};
use crate::prs::PrPanel;
use crate::{BrowseMsg, LauncherMsg};

/// Everything shown for one branch.
#[derive(Debug, Clone)]
pub struct BranchContent {
    pub branch: String,
    browser: Browser,
}

#[derive(Debug, Clone)]
pub struct RemoteRepo {
    /// URL as given to `git clone`.
    pub url: String,
    forge: Option<RepoRef>,
    info: Option<RepoInfo>,
    branches: Vec<String>,
    /// The forge has more branches than were listed.
    more_branches: bool,
    /// Searchable branch picker (options grow with search results).
    branch_combo: combo_box::State<String>,
    /// What's typed in the picker, to ignore stale search results.
    branch_query: String,
    branch: Option<String>,
    /// `None` while the selected branch is loading.
    content: Option<BranchContent>,
    /// Why files/history aren't available (unrecognised host).
    note: Option<String>,
    tab: Tab,
    /// The API client for this repo's forge, if recognised.
    client: Option<ForgeClient>,
}

impl RemoteRepo {
    /// Loads repo info, branches and the default branch's content through
    /// the forge's API, or just the branch list via `git ls-remote` when the
    /// host isn't recognised. Blocking.
    pub fn load(
        input: &str,
        forge: Option<RepoRef>,
        client: Option<ForgeClient>,
    ) -> Result<Self, String> {
        let url = normalize_clone_url(input);
        let mut repo = Self {
            url,
            forge: forge.clone(),
            info: None,
            branches: Vec::new(),
            more_branches: false,
            branch_combo: combo_box::State::default(),
            branch_query: String::new(),
            branch: None,
            content: None,
            note: None,
            tab: Tab::Files,
            client: client.clone(),
        };

        match (forge, client) {
            (Some(r), Some(client)) => {
                let info = client.repo(&r).map_err(|e| e.to_string())?;
                let branch = info.default_branch.clone();
                // The branch list and the default branch's content don't
                // depend on each other: fetch them at the same time.
                let (listed, content) = std::thread::scope(|s| {
                    let listed = s.spawn(|| client.branches(&r).unwrap_or_default());
                    let content = load_branch(&client, &r, &branch);
                    (listed.join().unwrap_or_default(), content)
                });
                let (mut branches, more) = listed;
                // Big projects only list some branches; always include the default.
                if !branches.contains(&branch) {
                    branches.push(branch.clone());
                }
                branches.sort_by_key(|b| (*b != branch, b.to_lowercase()));
                repo.more_branches = more;
                repo.content = Some(content?);
                repo.branches = branches;
                repo.branch = Some(branch);
                repo.info = Some(info);
            }
            _ => {
                let refs = list_remote_branches(&repo.url).map_err(|e| e.to_string())?;
                repo.branches = refs.branches;
                repo.branch = refs.default_branch;
                repo.note = Some(
                    "Showing branches only: Mergewell doesn't recognise this host. If it's a self-hosted GitLab, Forgejo or Gitea, add an account for it in Accounts to browse files and history."
                        .into(),
                );
            }
        }
        repo.branch_combo =
            combo_box::State::with_selection(repo.branches.clone(), repo.branch.as_ref());
        Ok(repo)
    }

    /// Records what's typed in the branch picker. Returns `true` when the
    /// caller should search the forge (it listed only some branches).
    pub fn set_branch_query(&mut self, query: String) -> bool {
        let search = self.more_branches && query.trim().chars().count() >= 2;
        self.branch_query = query;
        search
    }

    /// Adds search results to the picker, unless the query has moved on.
    pub fn add_search_results(&mut self, query: &str, found: Vec<String>) {
        if query != self.branch_query {
            return;
        }
        for name in merge_new(&self.branches, found) {
            self.branches.push(name.clone());
            self.branch_combo.push(name);
        }
    }

    /// The forge to load files and history from, with its client.
    /// The tabs shown, in order (Ctrl+1… picks them by position).
    pub fn tabs(&self) -> Vec<Tab> {
        if self.loader().is_some() {
            vec![Tab::Files, Tab::Commits, Tab::PullRequests]
        } else {
            Vec::new()
        }
    }

    pub fn loader(&self) -> Option<(ForgeClient, RepoRef)> {
        Some((self.client.clone()?, self.forge.clone()?))
    }

    pub fn browser_mut(&mut self) -> Option<&mut Browser> {
        self.content.as_mut().map(|c| &mut c.browser)
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    /// Switches branch; returns `true` if the caller should load it.
    pub fn select_branch(&mut self, branch: String) -> bool {
        let changed = self.branch.as_ref() != Some(&branch);
        self.branch = Some(branch);
        if changed && self.loader().is_some() {
            self.content = None;
            return true;
        }
        false
    }

    /// Applies a finished branch load, ignoring it if the user has moved on.
    pub fn branch_loaded(&mut self, content: BranchContent) {
        if self.branch.as_ref() == Some(&content.branch) {
            self.content = Some(content);
        }
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// `owner/name`, shown in the top bar.
    pub fn title(&self) -> String {
        self.info
            .as_ref()
            .map(|i| i.full_name.clone())
            .or_else(|| self.forge.as_ref().map(RepoRef::full_name))
            .unwrap_or_else(|| self.url.clone())
    }

    /// Top-bar controls: branch search, Open on web, and Clone to disk
    /// (the one primary action).
    pub fn toolbar(&self, idle: bool) -> Element<'_, Message> {
        let web_url = self
            .info
            .as_ref()
            .map(|i| i.web_url.clone())
            .or_else(|| self.forge.as_ref().map(RepoRef::web_url));
        row![
            combo_box(
                &self.branch_combo,
                if self.more_branches {
                    "Search all branches…"
                } else {
                    "Search branches…"
                },
                self.branch.as_ref(),
                |v| BrowseMsg::BranchSelected(v).into()
            )
            .on_input(|v| BrowseMsg::BranchSearch(v).into())
            .padding([5, 10])
            .width(iced::Length::Fixed(240.0)),
            Space::new().width(Fill),
            button(text("Open on web").size(14))
                .style(button::secondary)
                .on_press_maybe(web_url.map(Message::OpenWeb))
                .padding([6, 12]),
            button(text("Clone to disk").size(14))
                .on_press_maybe(
                    idle.then(|| Message::Launcher(LauncherMsg::CloneUrl(self.url.clone())))
                )
                .padding([6, 12]),
        ]
        .spacing(8)
        .align_y(iced::Center)
        .into()
    }

    pub fn view<'a>(&'a self, idle: bool, prs: &'a PrPanel) -> Element<'a, Message> {
        let mut meta = Vec::new();
        if let Some(f) = &self.forge {
            meta.push(f.kind.to_string());
        }
        if let Some(info) = &self.info {
            meta.push(if info.private { "private" } else { "public" }.into());
            meta.push(format!("★ {}", info.stars));
        }
        meta.push(if self.more_branches {
            format!("{}+ branches", self.branches.len())
        } else if self.branches.len() == 1 {
            "1 branch".into()
        } else {
            format!("{} branches", self.branches.len())
        });
        meta.push("not on disk".into());

        let mut col = column![].spacing(12);
        if self.loader().is_some() {
            let noun = crate::prs::Noun::from_kind(
                self.forge
                    .as_ref()
                    .map_or(mergewell_forge::ForgeKind::GitHub, |f| f.kind),
            );
            col = col.push(tab_strip(
                vec![
                    tab_button("Files", Tab::Files, self.tab),
                    tab_button("Commits", Tab::Commits, self.tab),
                    tab_button(noun.plural_title(), Tab::PullRequests, self.tab),
                ],
                meta.join("  ·  "),
            ));
        }

        let description = self.info.as_ref().and_then(|i| i.description.as_deref());
        let body: Element<'_, Message> = if let Some(note) = &self.note {
            text(note).size(14).into()
        } else if self.tab == Tab::PullRequests {
            prs.view(idle, None)
        } else {
            match &self.content {
                None => text("Loading branch…").into(),
                Some(c) if self.tab == Tab::Commits => c.browser.commits_view(CommitsExtras {
                    links: self.forge.as_ref().map(|forge| CommitLinks {
                        forge,
                        unpushed: None,
                    }),
                    ..CommitsExtras::default()
                }),
                Some(c) => c.browser.files_view(description, false),
            }
        };
        col.push(body).into()
    }
}

/// Names in `found` not already in `existing`, without duplicates, in order.
fn merge_new(existing: &[String], found: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in found {
        if !existing.contains(&name) && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Loads tree, commits, README and languages for one branch, running the
/// independent requests in parallel. Blocking.
pub fn load_branch(
    client: &ForgeClient,
    r: &RepoRef,
    branch: &str,
) -> Result<BranchContent, String> {
    let (tree, commits, gitlab_languages) = std::thread::scope(|s| {
        let commits = s.spawn(|| client.commits(r, branch));
        // GitLab's language stats don't need the tree; fetch them alongside.
        let languages = s.spawn(|| match client {
            ForgeClient::GitLab(_) => client.languages(r, &mergewell_forge::Tree::default()),
            _ => Vec::new(),
        });
        let tree = client.tree(r, branch);
        (
            tree,
            commits.join().expect("commits thread"),
            languages.join().unwrap_or_default(),
        )
    });
    let tree = tree.map_err(|e| e.to_string())?;
    let commits = commits.map_err(|e| e.to_string())?;
    // A README that fails to load just isn't shown.
    let readme = tree
        .readme()
        .and_then(|e| match client.file(r, branch, &e.path, e.size) {
            Ok(FileContent::Text(t)) => Some(t),
            _ => None,
        });
    let languages = if gitlab_languages.is_empty() {
        client.languages(r, &tree)
    } else {
        gitlab_languages
    };
    Ok(BranchContent {
        branch: branch.to_string(),
        browser: Browser::new(tree, commits, readme).with_languages(languages),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_search_results_without_duplicates() {
        let existing = vec!["main".to_string(), "dev".to_string()];
        let found = vec![
            "dev".into(),
            "feat/a".into(),
            "feat/a".into(),
            "feat/b".into(),
        ];
        assert_eq!(merge_new(&existing, found), ["feat/a", "feat/b"]);
    }

    /// Opens a large public GitLab project the way the app does.
    /// `cargo test -p mergewell-app opens_large -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn opens_large_gitlab_project_quickly() {
        let url = "https://gitlab.com/gitlab-org/editor-extensions/gitlab-lsp";
        let forge = mergewell_forge::detect(url);
        let client = forge
            .as_ref()
            .map(|r| ForgeClient::new(r.kind, &r.host, None));
        let start = std::time::Instant::now();
        let repo = RemoteRepo::load(url, forge, client).unwrap();
        let elapsed = start.elapsed();
        println!("opened in {elapsed:?}: {} branches", repo.branches.len());
        assert!(repo.content.is_some());
        assert!(repo.more_branches);
        assert!(elapsed.as_secs() < 20, "took {elapsed:?}");
    }
}
