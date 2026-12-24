//! Accounts, signing in, and finding repositories.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mergewell_forge as forge;
use mergewell_forge::accounts::{self, SignInMethod};
use mergewell_forge::oauth::{self, DeviceCode, OAuthToken, Poll};
use mergewell_forge::sync::LoginSync;
use mergewell_forge::{AccountStore, ForgeClient, RepoRef};
use mergewell_git as git;

use crate::local::{Clones, LocalRepo, Transfer};
use crate::repo::Repo;
use crate::types::{Account, AccountRepos, AppError, CloneInfo, ForgeKind, SignInStatus};

/// The signed-in accounts, shared by everything that makes requests.
pub(crate) struct Accounts {
    store: Mutex<AccountStore>,
    /// Held while reading a token, which may renew it. Renewing uses up the
    /// old refresh token, so two at once would sign the user out.
    renewing: Mutex<()>,
}

/// A panic elsewhere doesn't make the data here wrong.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Accounts {
    pub(crate) fn all(&self) -> Vec<forge::Account> {
        lock(&self.store).accounts().to_vec()
    }

    pub(crate) fn change<T>(
        &self,
        work: impl FnOnce(&mut AccountStore) -> Result<T, forge::ForgeError>,
    ) -> Result<T, AppError> {
        Ok(work(&mut lock(&self.store))?)
    }

    pub(crate) fn token(&self, account: &forge::Account) -> Result<String, AppError> {
        let _one_at_a_time = lock(&self.renewing);
        Ok(account.token()?)
    }

    /// A client for the repo's forge, signed in if there's an account there.
    pub(crate) fn client(&self, r: &RepoRef) -> Result<ForgeClient, AppError> {
        let account = lock(&self.store).for_host(&r.host).cloned();
        let token = account.map(|a| self.token(&a)).transpose()?;
        Ok(ForgeClient::new(r.kind, &r.host, token))
    }

    /// What to sign in to a clone's server with, if there's an account there.
    /// The host is only ever the one the address names.
    pub(crate) fn credential(&self, url: &str) -> Result<Option<git::Credential>, AppError> {
        let Some(host) = git::host_of(url) else {
            return Ok(None);
        };
        let Some(account) = self.account_for(host) else {
            return Ok(None);
        };
        Ok(Some(git::Credential {
            host: host.to_string(),
            username: account.git_username(),
            token: self.token(&account)?,
        }))
    }

    pub(crate) fn account_for(&self, clone_host: &str) -> Option<forge::Account> {
        let host = accounts::clone_host(clone_host);
        lock(&self.store).for_host(&host).cloned()
    }

    fn add(&self, account: forge::Account, secret: &str) -> Result<Account, AppError> {
        let added = Account::from(&account);
        lock(&self.store).add(account, secret)?;
        Ok(added)
    }
}

#[derive(uniffi::Object)]
pub struct Mergewell {
    pub(crate) accounts: Arc<Accounts>,
    clones: Clones,
    pub(crate) sync: LoginSync,
    pub(crate) syncing: Mutex<()>,
}

#[uniffi::export]
impl Mergewell {
    /// `data_dir` is where the list of accounts goes (no tokens), and
    /// `clones_dir` is where repositories are cloned to.
    #[uniffi::constructor]
    pub fn new(data_dir: String, clones_dir: String) -> Self {
        let store = AccountStore::load(PathBuf::from(data_dir).join("accounts.json"));
        Self {
            sync: LoginSync::beside(&store),
            syncing: Mutex::new(()),
            clones: Clones::new(clones_dir.into()),
            accounts: Arc::new(Accounts {
                store: Mutex::new(store),
                renewing: Mutex::new(()),
            }),
        }
    }

    pub fn accounts(&self) -> Vec<Account> {
        lock(&self.accounts.store)
            .accounts()
            .iter()
            .map(Account::from)
            .collect()
    }

    /// Checks a pasted token with the forge, then saves it in the Keychain.
    pub fn sign_in_with_token(
        &self,
        kind: ForgeKind,
        host: String,
        token: String,
    ) -> Result<Account, AppError> {
        let account = accounts::verify_token(kind.into(), &host, &token)?;
        self.accounts.add(account, &token)
    }

    /// Whether [`Mergewell::start_sign_in`] works there.
    pub fn has_browser_sign_in(&self, kind: ForgeKind, host: String) -> bool {
        oauth::app_for(kind.into(), &accounts::normalize_host(&host)).is_some()
    }

    /// Gets a code for the user to approve in the browser.
    pub fn start_sign_in(&self, kind: ForgeKind, host: String) -> Result<Arc<SignIn>, AppError> {
        let app = oauth::app_for(kind.into(), &accounts::normalize_host(&host))
            .ok_or_else(|| AppError::failed(format!("{host} needs a token to sign in")))?;
        let code = oauth::start_device_flow(app)?;
        Ok(Arc::new(SignIn {
            state: Mutex::new(Progress {
                seconds: code.interval().as_secs(),
                approved: None,
            }),
            code,
            accounts: self.accounts.clone(),
        }))
    }

    /// Forgets an account and deletes its token.
    pub fn sign_out(&self, account: Account) -> Result<(), AppError> {
        let mut store = lock(&self.accounts.store);
        let found = store
            .accounts()
            .iter()
            .find(|a| Account::from(*a) == account)
            .cloned();
        match found {
            Some(a) => {
                store.remove(&a)?;
                // It can't go on without the account the logins are kept on.
                if self.sync.is_on(&a) {
                    self.sync.stop()?;
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Every account's repositories. One account failing doesn't hide the rest.
    pub fn my_repositories(&self) -> Vec<AccountRepos> {
        let accounts = lock(&self.accounts.store).accounts().to_vec();
        accounts
            .iter()
            .map(|a| {
                let listed = self.accounts.token(a).and_then(|token| {
                    let client = ForgeClient::new(a.kind, &a.host, Some(token));
                    Ok(client.my_repositories()?)
                });
                let (repos, error) = match listed {
                    Ok(repos) => (repos.into_iter().map(Into::into).collect(), None),
                    Err(e) => (Vec::new(), Some(e.to_string())),
                };
                AccountRepos {
                    account: a.into(),
                    repos,
                    error,
                }
            })
            .collect()
    }

    /// A repository by address: `https://host/owner/name`, `host/owner/name`,
    /// or `owner/name` on GitHub. Makes no requests.
    pub fn repo(&self, address: String) -> Result<Arc<Repo>, AppError> {
        let known = lock(&self.accounts.store).clone();
        let found = forge::detect_with(&full_address(&address), |host| {
            known.for_host(host).map(|a| a.kind)
        })
        .ok_or_else(|| {
            AppError::failed(
                "That isn't a repository on GitHub, GitLab, Codeberg or a server you're signed in to.",
            )
        })?;
        Ok(Arc::new(Repo::new(self.accounts.clone(), found)))
    }

    /// The repositories cloned to this device, by name.
    pub fn clones(&self) -> Vec<CloneInfo> {
        self.clones.list()
    }

    /// The clone of `repo` on this device, if there is one.
    pub fn clone_of(&self, repo: Arc<Repo>) -> Option<String> {
        self.clones.find(&repo.clone_url())
    }

    /// Clones `repo` and returns the new clone's name.
    pub fn clone_repo(&self, repo: Arc<Repo>, transfer: Arc<Transfer>) -> Result<String, AppError> {
        let url = repo.clone_url();
        let dir = self.clones.free_dir(&repo.full_name());
        git::clone(
            &url,
            &dir,
            self.accounts.credential(&url)?,
            transfer.inner(),
        )?;
        Ok(dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned())
    }

    pub fn open_clone(&self, name: String) -> Result<Arc<LocalRepo>, AppError> {
        let dir = self.clones.dir(&name)?;
        let repo = LocalRepo::open(&dir, self.accounts.clone())?;
        Ok(Arc::new(repo))
    }

    /// Deletes a clone and everything in it.
    pub fn delete_clone(&self, name: String) -> Result<(), AppError> {
        let dir = self.clones.dir(&name)?;
        std::fs::remove_dir_all(dir)
            .map_err(|e| AppError::failed(format!("Couldn't delete {name}: {e}")))
    }

    /// Saves, reads back and deletes a made-up token, to find out whether
    /// the Keychain works here. `None` if it does.
    pub fn storage_problem(&self) -> Option<String> {
        accounts::check_storage().err().map(|e| e.to_string())
    }
}

/// The page to create a token on, with the permissions filled in if possible.
#[uniffi::export]
pub fn token_page(kind: ForgeKind, host: String) -> String {
    accounts::token_page(kind.into(), &accounts::normalize_host(&host))
}

/// What to tick on that page.
#[uniffi::export]
pub fn token_hint(kind: ForgeKind) -> String {
    accounts::token_hint(kind.into()).to_string()
}

fn full_address(input: &str) -> String {
    let input = input.trim();
    if input.contains("://") || input.contains('@') {
        return input.to_string();
    }
    match input.split_once('/') {
        Some((first, _)) if first.contains('.') => format!("https://{input}"),
        _ => format!("https://github.com/{input}"),
    }
}

/// A browser sign-in waiting for approval.
#[derive(uniffi::Object)]
pub struct SignIn {
    code: DeviceCode,
    accounts: Arc<Accounts>,
    state: Mutex<Progress>,
}

struct Progress {
    seconds: u64,
    /// Handed out only once, so it's kept until the account is saved.
    approved: Option<OAuthToken>,
}

#[uniffi::export]
impl SignIn {
    pub fn user_code(&self) -> String {
        self.code.user_code.clone()
    }

    /// The page to approve it on.
    pub fn url(&self) -> String {
        self.code.browser_url().to_string()
    }

    /// Asks once whether it's been approved, and saves the account if so. An
    /// error means this code is no use any more, or (once approved) that the
    /// account couldn't be saved, which can be tried again.
    pub fn poll(&self) -> Result<SignInStatus, AppError> {
        let mut state = lock(&self.state);
        let token = match state.approved.clone() {
            Some(token) => token,
            None => match oauth::poll_token(&self.code) {
                // Couldn't ask this time: that isn't a no.
                Err(_) | Ok(Poll::Pending) => {
                    return Ok(SignInStatus::Waiting {
                        seconds: state.seconds,
                    });
                }
                Ok(Poll::SlowDown) => {
                    state.seconds += 5;
                    return Ok(SignInStatus::Waiting {
                        seconds: state.seconds,
                    });
                }
                Ok(Poll::Over(e)) => return Err(e.into()),
                Ok(Poll::Approved(token)) => state.approved.insert(token).clone(),
            },
        };
        let app = self.code.app;
        let mut account = accounts::verify_token(app.kind, app.host, &token.access_token)?;
        account.method = SignInMethod::Browser;
        let account = self.accounts.add(account, &token.to_secret())?;
        Ok(SignInStatus::Done { account })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> Mergewell {
        Mergewell::new("/nonexistent".into(), "/nonexistent/clones".into())
    }

    #[test]
    fn finds_repositories_by_address() {
        for (address, url) in [
            (
                "curxxed-mc/mergewell",
                "https://github.com/curxxed-mc/mergewell",
            ),
            (
                " codeberg.org/forgejo/forgejo ",
                "https://codeberg.org/forgejo/forgejo",
            ),
            ("https://gitlab.com/a/b/c.git", "https://gitlab.com/a/b/c"),
            ("git@github.com:o/r.git", "https://github.com/o/r"),
        ] {
            assert_eq!(app().repo(address.into()).unwrap().web_url(), url);
        }
        for bad in ["", "mergewell", "example.org/a/b", "github.com/o/r/pull/1"] {
            assert!(app().repo(bad.into()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_registered_forges_have_browser_sign_in() {
        assert!(app().has_browser_sign_in(ForgeKind::GitHub, "github.com".into()));
        assert!(app().has_browser_sign_in(ForgeKind::GitLab, "https://gitlab.com/".into()));
        assert!(!app().has_browser_sign_in(ForgeKind::GitLab, "git.example.org".into()));
        assert!(!app().has_browser_sign_in(ForgeKind::Forgejo, "codeberg.org".into()));
    }
}
