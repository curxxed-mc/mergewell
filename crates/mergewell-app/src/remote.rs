//! Browsing a repository on its forge without cloning it.

use iced::widget::{Space, button, column, pick_list, row, text};
use iced::{Element, Fill};
use mergewell_core::{list_remote_branches, normalize_clone_url};
use mergewell_forge::{FileContent, ForgeKind, GitHubBrowser, RepoInfo, RepoRef};

use crate::browser::{Browser, Tab, tab_button};
use crate::{Message, bold};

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
    branch: Option<String>,
    /// `None` while the selected branch is loading.
    content: Option<BranchContent>,
    /// Why files/history aren't available (non-GitHub hosts for now).
    note: Option<String>,
    tab: Tab,
}

impl RemoteRepo {
    /// Fetches branches, repo info and the default branch. Blocking.
    pub fn load(gh: &GitHubBrowser, input: &str) -> Result<Self, String> {
        let url = normalize_clone_url(input);
        let forge = mergewell_forge::detect(&url);
        let refs = list_remote_branches(&url).map_err(|e| e.to_string())?;

        let mut repo = Self {
            url,
            forge: forge.clone(),
            info: None,
            branches: refs.branches,
            branch: refs.default_branch,
            content: None,
            note: None,
            tab: Tab::Files,
        };

        match forge {
            Some(r) if r.kind == ForgeKind::GitHub => {
                let info = gh.repo(&r.owner, &r.name).map_err(|e| e.to_string())?;
                let branch = info.default_branch.clone();
                repo.content = Some(load_branch(gh, &r, &branch)?);
                repo.branch = Some(branch);
                repo.info = Some(info);
            }
            Some(r) => {
                repo.note = Some(format!(
                    "Showing branches only. Browsing files and history on {} is coming next.",
                    r.kind
                ));
            }
            None => {
                repo.note = Some(
                    "Showing branches only: this host isn't one Mergewell recognises yet.".into(),
                );
            }
        }
        Ok(repo)
    }

    /// The forge to load files and history from (GitHub only for now).
    pub fn forge(&self) -> Option<&RepoRef> {
        self.forge.as_ref().filter(|r| r.kind == ForgeKind::GitHub)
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
        if changed && self.forge().is_some() {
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

    pub fn view(&self, idle: bool) -> Element<'_, Message> {
        let title = self
            .info
            .as_ref()
            .map(|i| i.full_name.clone())
            .or_else(|| self.forge.as_ref().map(RepoRef::full_name))
            .unwrap_or_else(|| self.url.clone());

        let mut meta = Vec::new();
        if let Some(f) = &self.forge {
            meta.push(f.kind.to_string());
        }
        if let Some(info) = &self.info {
            meta.push(if info.private { "private" } else { "public" }.into());
            meta.push(format!("★ {}", info.stars));
        }
        meta.push(format!("{} branch(es)", self.branches.len()));
        meta.push("not on disk".into());

        let mut info_col = column![text(title).size(24).font(bold())].spacing(4);
        if let Some(desc) = self.info.as_ref().and_then(|i| i.description.as_ref()) {
            info_col = info_col.push(text(desc).size(14));
        }
        info_col = info_col.push(text(meta.join("  ·  ")).size(13));

        let web_url = self
            .info
            .as_ref()
            .map(|i| i.web_url.clone())
            .or_else(|| self.forge.as_ref().map(RepoRef::web_url));

        let header = row![
            info_col.width(Fill),
            button("Open on web")
                .on_press_maybe(web_url.map(Message::OpenWeb))
                .padding([8, 16]),
            button("Clone to disk")
                .on_press_maybe(idle.then(|| Message::CloneUrl(self.url.clone())))
                .padding([8, 16]),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let mut controls = row![
            text("Branch").size(14),
            pick_list(
                self.branches.as_slice(),
                self.branch.clone(),
                Message::BranchSelected
            )
            .padding([6, 10]),
        ]
        .spacing(8)
        .align_y(iced::Center);
        if self.forge().is_some() {
            controls = controls
                .push(Space::new().width(16))
                .push(tab_button("Files", Tab::Files, self.tab))
                .push(tab_button("Commits", Tab::Commits, self.tab));
        }

        let body: Element<'_, Message> = if let Some(note) = &self.note {
            text(note).size(14).into()
        } else {
            match &self.content {
                None => text("Loading branch…").into(),
                Some(c) if self.tab == Tab::Commits => c.browser.commits_view(),
                Some(c) => c.browser.files_view(),
            }
        };

        let languages: Element<'_, Message> = match &self.content {
            Some(c) => c.browser.languages_view(),
            None => column![].into(),
        };
        column![header, languages, controls, body]
            .spacing(14)
            .into()
    }
}

/// Loads tree, commits and README for one branch from GitHub. Blocking.
pub fn load_branch(gh: &GitHubBrowser, r: &RepoRef, branch: &str) -> Result<BranchContent, String> {
    let tree = gh
        .tree(&r.owner, &r.name, branch)
        .map_err(|e| e.to_string())?;
    let commits = gh
        .commits(&r.owner, &r.name, branch)
        .map_err(|e| e.to_string())?;
    // A README that fails to load just isn't shown.
    let readme =
        tree.readme().and_then(
            |e| match gh.file(&r.owner, &r.name, branch, &e.path, e.size) {
                Ok(FileContent::Text(t)) => Some(t),
                _ => None,
            },
        );
    Ok(BranchContent {
        branch: branch.to_string(),
        browser: Browser::new(tree, commits, readme),
    })
}
