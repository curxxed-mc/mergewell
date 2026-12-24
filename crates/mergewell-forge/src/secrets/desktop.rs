//! The system keyring when one is running, else a file only the user can read.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{SERVICE, TokenStorage};
use crate::ForgeError;
use crate::accounts::config_dir;

pub fn token_storage() -> TokenStorage {
    if keyring_available() {
        TokenStorage::SystemKeyring
    } else {
        TokenStorage::File(token_file_path())
    }
}

pub(crate) fn get(key: &str) -> Result<String, ForgeError> {
    if keyring_available()
        && let Ok(token) = keyring::Entry::new(SERVICE, key).and_then(|e| e.get_password())
    {
        return Ok(token);
    }
    read_token_file(&token_file_path())
        .remove(key)
        .ok_or_else(|| ForgeError::Keyring(format!("no saved token for {key}")))
}

pub(crate) fn set(key: &str, secret: &str) -> Result<(), ForgeError> {
    if keyring_available() {
        keyring::Entry::new(SERVICE, key)
            .and_then(|e| e.set_password(secret))
            .map_err(keyring_error)?;
        // Don't leave an older copy in the file.
        remove_from_token_file(&token_file_path(), key)
    } else {
        let path = token_file_path();
        let mut tokens = read_token_file(&path);
        tokens.insert(key.to_string(), secret.to_string());
        write_token_file(&path, &tokens)
    }
}

pub(crate) fn delete(key: &str) -> Result<(), ForgeError> {
    if keyring_available() {
        match keyring::Entry::new(SERVICE, key).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(keyring_error(e)),
        }
    }
    remove_from_token_file(&token_file_path(), key)
}

fn keyring_available() -> bool {
    keyring::Entry::store_status().is_ok()
}

fn keyring_error(e: keyring::Error) -> ForgeError {
    ForgeError::Keyring(e.to_string())
}

fn token_file_path() -> PathBuf {
    config_dir().join("tokens.json")
}

fn read_token_file(path: &Path) -> BTreeMap<String, String> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_token_file(path: &Path, tokens: &BTreeMap<String, String>) -> Result<(), ForgeError> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let io = |e: std::io::Error| ForgeError::Keyring(format!("{}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600) // owner read/write only, from the moment it exists
        .open(&tmp)
        .map_err(io)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(io)?;
    f.write_all(&serde_json::to_vec_pretty(tokens).expect("tokens serialize"))
        .map_err(io)?;
    std::fs::rename(&tmp, path).map_err(io)
}

fn remove_from_token_file(path: &Path, key: &str) -> Result<(), ForgeError> {
    let mut tokens = read_token_file(path);
    if tokens.remove(key).is_some() {
        write_token_file(path, &tokens)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_file_is_private_and_round_trips() {
        use std::os::unix::fs::PermissionsExt;
        let path =
            std::env::temp_dir().join(format!("mergewell-tokens-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut tokens = BTreeMap::new();
        tokens.insert("me@codeberg.org".to_string(), "abc".to_string());
        tokens.insert("you@gitlab.com".to_string(), "def".to_string());
        write_token_file(&path, &tokens).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(read_token_file(&path), tokens);
        remove_from_token_file(&path, "me@codeberg.org").unwrap();
        assert_eq!(read_token_file(&path).len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
