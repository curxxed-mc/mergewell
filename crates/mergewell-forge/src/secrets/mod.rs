//! Where tokens are kept: the desktop's keyring (or a private file without
//! one), or the Keychain on iOS.

use std::path::PathBuf;

#[cfg(not(target_os = "ios"))]
mod desktop;
#[cfg(not(target_os = "ios"))]
use desktop as platform;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
use ios as platform;

pub use platform::token_storage;
pub(crate) use platform::{delete, get, set};

const SERVICE: &str = "mergewell";

/// Where tokens are kept on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenStorage {
    /// The desktop's Secret Service (KWallet, GNOME Keyring, KeePassXC), or
    /// the Keychain on iOS.
    SystemKeyring,
    /// A file only the current user can read.
    File(PathBuf),
}
