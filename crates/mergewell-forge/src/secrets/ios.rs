//! The iOS Keychain. There's deliberately no file to fall back to: when the
//! Keychain refuses, the caller gets the error.
//!
//! Items have no access group, so they go in the app's own. LiveContainer
//! runs apps inside itself and puts them in a group it's allowed to use.

use apple_native_keyring_store::protected::{AccessPolicy, Cred};
use keyring_core::{Entry, Error};

use super::{SERVICE, TokenStorage};
use crate::ForgeError;

pub fn token_storage() -> TokenStorage {
    TokenStorage::SystemKeyring
}

pub(crate) fn get(key: &str) -> Result<String, ForgeError> {
    match entry(key)?.get_password() {
        Ok(secret) => Ok(secret),
        Err(Error::NoEntry) => Err(ForgeError::Keyring(format!(
            "no saved token for {key}; sign in again"
        ))),
        Err(e) => Err(keychain_error(e)),
    }
}

pub(crate) fn set(key: &str, secret: &str) -> Result<(), ForgeError> {
    entry(key)?.set_password(secret).map_err(keychain_error)
}

pub(crate) fn delete(key: &str) -> Result<(), ForgeError> {
    match entry(key)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(e) => Err(keychain_error(e)),
    }
}

/// Readable only while the phone is unlocked, and never part of a backup
/// that's restored to another one.
fn entry(key: &str) -> Result<Entry, ForgeError> {
    Cred::build(
        SERVICE,
        key,
        AccessPolicy::WhenUnlockedThisDeviceOnly,
        None,
        false,
    )
    .map_err(keychain_error)
}

fn keychain_error(e: Error) -> ForgeError {
    ForgeError::Keyring(e.to_string())
}
