//! Syncing logins with the user's other devices.

use mergewell_forge::sync::SyncCode;

use crate::app::{Mergewell, lock};
use crate::types::{Account, AppError, WaitingLogin};

#[uniffi::export]
impl Mergewell {
    /// The GitHub account the logins are kept on, if syncing is on.
    pub fn sync_owner(&self) -> Option<String> {
        self.sync.owner()
    }

    /// Whether signing out of this account ends syncing here.
    pub fn sync_needs(&self, account: Account) -> bool {
        self.accounts
            .all()
            .iter()
            .any(|a| Account::from(a) == account && self.sync.is_on(a))
    }

    /// Sets it up with a new code. Fails with `AlreadySyncing` if there are
    /// synced logins already, unless they're to be replaced.
    pub fn start_sync(&self, replace: bool) -> Result<(), AppError> {
        let _one_at_a_time = lock(&self.syncing);
        let accounts = self.accounts.all();
        let on = accounts
            .iter()
            .find(|a| a.host == "github.com")
            .ok_or_else(|| AppError::failed("Sign in to GitHub first."))?;
        Ok(self.sync.start(on, replace)?)
    }

    /// Joins the device that showed this code.
    pub fn join_sync(&self, code: String) -> Result<(), AppError> {
        let _one_at_a_time = lock(&self.syncing);
        let code = SyncCode::parse(&code)?;
        Ok(self.sync.join(&code, &self.accounts.all())?)
    }

    /// Sends and gets changes. Returns the accounts to sign in to here too.
    pub fn sync_now(&self) -> Result<Vec<WaitingLogin>, AppError> {
        let _one_at_a_time = lock(&self.syncing);
        let Some(found) = self.sync.exchange(&self.accounts.all())? else {
            return Ok(Vec::new());
        };
        let done = self
            .accounts
            .change(|store| self.sync.finish(store, found))?;
        Ok(done.waiting.into_iter().map(Into::into).collect())
    }

    /// The code for another device.
    pub fn sync_code(&self) -> Result<String, AppError> {
        Ok(self.sync.code()?.to_text())
    }

    /// Makes a new code. The other devices are out until they get it.
    pub fn change_sync_code(&self) -> Result<(), AppError> {
        let _one_at_a_time = lock(&self.syncing);
        Ok(self.sync.change_code(&self.accounts.all())?)
    }

    pub fn stop_sync(&self) -> Result<(), AppError> {
        Ok(self.sync.stop()?)
    }

    /// Takes this one off the list everywhere, with the next sync.
    pub fn forget_waiting(&self, login: WaitingLogin) -> Result<(), AppError> {
        Ok(self.sync.forget(&login.into())?)
    }
}
