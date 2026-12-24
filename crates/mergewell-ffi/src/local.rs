//! Repositories cloned to this device.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mergewell_forge::accounts;
use mergewell_git as git;

use crate::app::Accounts;
use crate::types::*;

/// The folder the clones are in.
pub(crate) struct Clones {
    root: PathBuf,
}

impl Clones {
    pub fn new(root: PathBuf) -> Self {
        // Clones cut short by the app being closed. In the background: there
        // can be a lot in them.
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".cloning-"))
            .map(|e| e.path())
            .collect();
        if !leftovers.is_empty() {
            std::thread::spawn(move || {
                for dir in leftovers {
                    // Whatever stays is tried again next time.
                    let _ = std::fs::remove_dir_all(dir);
                }
            });
        }
        Self { root }
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join(".git").is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names
    }

    fn remote(&self, name: &str) -> Option<String> {
        let repo = git::LocalRepo::open(self.root.join(name)).ok()?;
        repo.overview().ok()?.remote_url
    }

    pub fn list(&self) -> Vec<CloneInfo> {
        self.names()
            .into_iter()
            .map(|name| CloneInfo {
                from: self.remote(&name).map(|u| plain(&u)).unwrap_or_default(),
                name,
            })
            .collect()
    }

    pub fn find(&self, url: &str) -> Option<String> {
        let wanted = plain(url);
        self.list()
            .into_iter()
            .find(|c| c.from.eq_ignore_ascii_case(&wanted))
            .map(|c| c.name)
    }

    /// The folder of a clone that exists.
    pub fn dir(&self, name: &str) -> Result<PathBuf, AppError> {
        if !self.names().iter().any(|n| n == name) {
            return Err(AppError::failed(format!(
                "There's no clone \"{name}\" here."
            )));
        }
        Ok(self.root.join(name))
    }

    /// `name`, or `owner-name` if that's taken, or that with a number.
    pub fn free_dir(&self, full_name: &str) -> PathBuf {
        let short = full_name.rsplit('/').next().unwrap_or_default();
        let long = safe(&full_name.replace('/', "-"));
        let numbered = (2..).map(|n| format!("{long}-{n}"));
        [safe(short), long.clone()]
            .into_iter()
            .chain(numbered)
            .map(|name| self.root.join(name))
            .find(|dir| !dir.exists())
            .unwrap_or_else(|| self.root.join(long))
    }
}

/// A repository's name as a folder's. The forge decides the name, so it
/// can't be trusted to be one.
fn safe(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| match c {
            c if c.is_alphanumeric() => c,
            '.' | '_' => c,
            _ => '-',
        })
        .take(100)
        .collect();
    match name.trim_start_matches('.') {
        "" => "repository".into(),
        name => name.into(),
    }
}

/// `https://github.com/o/r.git` → `github.com/o/r`
fn plain(url: &str) -> String {
    let path = url
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map_or("", |(_, path)| path);
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let host = git::host_of(url).unwrap_or_default();
    format!("{host}/{path}")
}

/// A clone, fetch, pull or push to watch and stop from another thread.
#[derive(Default, uniffi::Object)]
pub struct Transfer(Arc<git::Transfer>);

impl Transfer {
    pub(crate) fn inner(&self) -> Arc<git::Transfer> {
        self.0.clone()
    }
}

#[uniffi::export]
impl Transfer {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn progress(&self) -> TransferProgress {
        self.0.progress().into()
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }
}

#[derive(uniffi::Object)]
pub struct LocalRepo {
    repo: git::LocalRepo,
    accounts: Arc<Accounts>,
}

impl LocalRepo {
    pub(crate) fn open(dir: &Path, accounts: Arc<Accounts>) -> Result<Self, AppError> {
        Ok(Self {
            repo: git::LocalRepo::open(dir)?,
            accounts,
        })
    }

    fn credential(&self) -> Result<Option<git::Credential>, AppError> {
        match self.repo.overview()?.remote_url {
            Some(url) => self.accounts.credential(&url),
            None => Ok(None),
        }
    }
}

#[uniffi::export]
impl LocalRepo {
    pub fn overview(&self) -> Result<Overview, AppError> {
        Ok(self.repo.overview()?.into())
    }

    /// The server it was cloned from. Names and emails are kept for each.
    pub fn host(&self) -> Result<String, AppError> {
        let url = self.repo.overview()?.remote_url.unwrap_or_default();
        Ok(accounts::clone_host(git::host_of(&url).unwrap_or_default()))
    }

    /// The name and noreply address of the account there, if there is one.
    pub fn suggested_author(&self) -> Result<Option<Person>, AppError> {
        let Some(account) = self.accounts.account_for(&self.host()?) else {
            return Ok(None);
        };
        let token = self.accounts.token(&account)?;
        Ok(Some(accounts::commit_author(&account, &token)?.into()))
    }

    pub fn changes(&self) -> Result<Vec<LocalChange>, AppError> {
        Ok(self.repo.changes()?.into_iter().map(Into::into).collect())
    }

    pub fn change_diff(&self, path: String) -> Result<Vec<FileDiff>, AppError> {
        let files = self.repo.change_diff(&path)?;
        Ok(files.into_iter().map(Into::into).collect())
    }

    /// Commits these files, these parts of others, and nothing else. Returns
    /// the commit's id.
    pub fn commit(
        &self,
        paths: Vec<String>,
        parts: Vec<Part>,
        summary: String,
        description: String,
        author: Person,
    ) -> Result<String, AppError> {
        let parts: Vec<_> = parts.into_iter().map(Into::into).collect();
        Ok(self
            .repo
            .commit(&paths, &parts, &summary, &description, &author.into())?)
    }

    /// Adds these to the last commit and gives it a new message.
    pub fn amend(
        &self,
        paths: Vec<String>,
        parts: Vec<Part>,
        summary: String,
        description: String,
        committer: Person,
    ) -> Result<String, AppError> {
        let parts: Vec<_> = parts.into_iter().map(Into::into).collect();
        Ok(self
            .repo
            .amend(&paths, &parts, &summary, &description, &committer.into())?)
    }

    /// Makes the last commit's changes uncommitted again. Returns what it
    /// said.
    pub fn undo_commit(&self) -> Result<CommitMessage, AppError> {
        Ok(self.repo.undo_commit()?.into())
    }

    /// Puts a file back as it was in the last commit. What it was is kept as
    /// a stash.
    pub fn discard(&self, path: String) -> Result<(), AppError> {
        Ok(self.repo.discard(&path)?)
    }

    /// The same for some of its lines.
    pub fn discard_lines(&self, part: Part) -> Result<(), AppError> {
        Ok(self.repo.discard_lines(&part.into())?)
    }

    pub fn stash(&self) -> Result<(), AppError> {
        Ok(self.repo.stash()?)
    }

    pub fn stashes(&self) -> Result<Vec<Stash>, AppError> {
        Ok(self.repo.stashes()?.into_iter().map(Into::into).collect())
    }

    pub fn stash_diff(&self, id: String) -> Result<Vec<FileDiff>, AppError> {
        let files = self.repo.stash_diff(&id)?;
        Ok(files.into_iter().map(Into::into).collect())
    }

    /// Puts the changes back and drops the stash, or does nothing at all.
    pub fn restore_stash(&self, id: String) -> Result<(), AppError> {
        Ok(self.repo.restore_stash(&id)?)
    }

    pub fn drop_stash(&self, id: String) -> Result<(), AppError> {
        Ok(self.repo.drop_stash(&id)?)
    }

    /// The latest commits on the checked-out branch.
    pub fn log(&self) -> Result<Vec<LocalCommit>, AppError> {
        Ok(self.repo.log(200)?.into_iter().map(Into::into).collect())
    }

    pub fn commit_detail(&self, sha: String) -> Result<Commit, AppError> {
        // No web page: it may not be on the server yet.
        Ok(Commit::new(self.repo.commit_detail(&sha)?, String::new()))
    }

    pub fn branches(&self) -> Result<LocalBranches, AppError> {
        Ok(self.repo.branches()?.into())
    }

    pub fn switch_branch(&self, name: String) -> Result<(), AppError> {
        Ok(self.repo.switch(&name)?)
    }

    pub fn stash_and_switch(&self, name: String) -> Result<(), AppError> {
        Ok(self.repo.stash_and_switch(&name)?)
    }

    pub fn create_branch(&self, name: String) -> Result<(), AppError> {
        Ok(self.repo.create_branch(&name)?)
    }

    /// Fails with `Unmerged` if commits would be lost, unless `anyway`.
    pub fn delete_branch(&self, name: String, anyway: bool) -> Result<(), AppError> {
        Ok(self.repo.delete_branch(&name, anyway)?)
    }

    pub fn fetch(&self, transfer: Arc<Transfer>) -> Result<(), AppError> {
        Ok(self.repo.fetch(self.credential()?, transfer.inner())?)
    }

    /// Combines both sides only if there's a `merger` to do it as.
    pub fn pull(
        &self,
        transfer: Arc<Transfer>,
        merger: Option<Person>,
    ) -> Result<PullResult, AppError> {
        let merger = merger.map(Into::into);
        let credential = self.credential()?;
        let done = self
            .repo
            .pull(credential, transfer.inner(), merger.as_ref())?;
        Ok(done.into())
    }

    /// Merges a branch into the checked-out one, like [`Self::pull`].
    pub fn merge(&self, name: String, merger: Option<Person>) -> Result<PullResult, AppError> {
        let merger = merger.map(Into::into);
        Ok(self.repo.merge(&name, merger.as_ref())?.into())
    }

    pub fn conflict(&self, path: String) -> Result<Conflict, AppError> {
        Ok(self.repo.conflict(&path)?.into())
    }

    /// Resolves a file with a pick for each of its conflicts.
    pub fn resolve_picks(
        &self,
        path: String,
        version: String,
        picks: Vec<ConflictPick>,
    ) -> Result<(), AppError> {
        let picks: Vec<_> = picks.into_iter().map(Into::into).collect();
        Ok(self.repo.resolve_picks(&path, &version, &picks)?)
    }

    /// Takes my version of the whole file, or the incoming one. If it's
    /// deleted there, it's deleted here.
    pub fn resolve_side(&self, path: String, mine: bool) -> Result<(), AppError> {
        let side = match mine {
            true => git::Side::Mine,
            false => git::Side::Incoming,
        };
        Ok(self.repo.resolve_side(&path, side)?)
    }

    /// Takes the file as it was edited by hand.
    pub fn mark_resolved(&self, path: String) -> Result<(), AppError> {
        Ok(self.repo.mark_resolved(&path)?)
    }

    /// Commits the merge. Returns the commit's id.
    pub fn finish_merge(&self, author: Person) -> Result<String, AppError> {
        Ok(self.repo.finish_merge(&author.into())?)
    }

    pub fn cancel_merge(&self) -> Result<(), AppError> {
        Ok(self.repo.cancel_merge()?)
    }

    pub fn push(&self, transfer: Arc<Transfer>) -> Result<(), AppError> {
        Ok(self.repo.push(self.credential()?, transfer.inner())?)
    }

    pub fn at_risk(&self) -> Result<AtRisk, AppError> {
        let risk = self.repo.at_risk()?;
        Ok(AtRisk {
            commits: risk.commits as u64,
            changes: risk.changes as u64,
            stashes: risk.stashes as u64,
        })
    }

    pub fn folder(&self, path: String) -> Result<Vec<FileEntry>, AppError> {
        Ok(self
            .repo
            .folder(&path)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn file(&self, path: String) -> Result<FileContent, AppError> {
        Ok(self.repo.file(&path)?.into())
    }

    /// Saves an edit of `seen`, unless the file has changed since.
    pub fn save_file(&self, path: String, seen: String, text: String) -> Result<(), AppError> {
        Ok(self.repo.save_file(&path, &seen, &text)?)
    }

    pub fn create_file(&self, path: String) -> Result<(), AppError> {
        Ok(self.repo.create_file(&path)?)
    }

    pub fn delete_file(&self, path: String) -> Result<(), AppError> {
        Ok(self.repo.delete_file(&path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_folders_stay_in_their_place() {
        let root = tempfile::tempdir().unwrap();
        let clones = Clones::new(root.path().into());
        let next = |full: &str| {
            let dir = clones.free_dir(full);
            assert_eq!(dir.parent(), Some(root.path()));
            dir.file_name().unwrap().to_str().unwrap().to_string()
        };
        assert_eq!(next("o/r"), "r");
        std::fs::create_dir(root.path().join("r")).unwrap();
        assert_eq!(next("o/r"), "o-r");
        std::fs::create_dir(root.path().join("o-r")).unwrap();
        assert_eq!(next("o/r"), "o-r-2");
        assert_eq!(next("o/.."), "repository");
        assert_eq!(next("o/.git"), "git");
        // A folder that isn't a clone isn't listed, opened or deleted.
        assert!(clones.list().is_empty());
        for name in ["r", "..", ""] {
            assert!(clones.dir(name).is_err());
        }
    }

    #[test]
    fn addresses_are_compared_without_the_extras() {
        assert_eq!(plain("https://github.com/o/r.git"), "github.com/o/r");
        assert_eq!(
            plain("https://u:p@git.example.org/a/b/c/"),
            "git.example.org/a/b/c"
        );
    }
}
