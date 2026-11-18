//! Signed-in forge accounts.
//!
//! The account list (forge, host, username; no secrets) lives in
//! `~/.config/mergewell/accounts.json`. Tokens live in the system keyring
//! (Secret Service: KWallet, GNOME Keyring, KeePassXC) when one is running;
//! otherwise in `~/.config/mergewell/tokens.json`, readable only by the user
//! (the same approach the GitHub CLI takes).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ureq::Agent;

use crate::oauth::OAuthToken;
use crate::{ForgeError, ForgeKind};

const KEYRING_SERVICE: &str = "mergewell";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub kind: ForgeKind,
    /// e.g. `github.com`, `gitlab.com`, `codeberg.org`, `git.example.org`.
    pub host: String,
    pub username: String,
    /// How the account was added. Older account files have no field: token.
    #[serde(default)]
    pub method: SignInMethod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SignInMethod {
    /// A personal access token the user pasted.
    #[default]
    Token,
    /// OAuth through the browser; the stored secret is an [`OAuthToken`]
    /// (JSON) that may need renewing.
    Browser,
}

impl Account {
    /// Identifies the token in the keyring.
    fn keyring_user(&self) -> String {
        format!("{}@{}", self.username, self.host)
    }

    /// The token for this account: from the keyring, else the token file.
    /// The token to use now. Browser sign-ins are renewed first when they
    /// expire within five minutes (a network request).
    pub fn token(&self) -> Result<String, ForgeError> {
        let stored = self.stored_secret()?;
        if self.method == SignInMethod::Token {
            return Ok(stored);
        }
        let token: OAuthToken = serde_json::from_str(&stored).map_err(|_| {
            ForgeError::Keyring("saved sign-in is unreadable; sign in again".into())
        })?;
        if !token.expires_within(Duration::from_secs(300)) {
            return Ok(token.access_token);
        }
        let (Some(app), Some(refresh)) = (
            crate::oauth::app_for(self.kind, &self.host),
            token.refresh_token.as_deref(),
        ) else {
            return Err(ForgeError::Keyring(
                "your sign-in expired; sign in again from Accounts".into(),
            ));
        };
        let mut fresh = crate::oauth::refresh(app, refresh)?;
        // Some servers don't rotate the refresh token; keep the old one.
        if fresh.refresh_token.is_none() {
            fresh.refresh_token = token.refresh_token.clone();
        }
        self.store_token(&serde_json::to_string(&fresh).expect("token serializes"))?;
        Ok(fresh.access_token)
    }

    /// True if this is a browser sign-in whose token expires within `margin`.
    pub fn needs_refresh(&self, margin: Duration) -> bool {
        self.method == SignInMethod::Browser
            && self
                .stored_secret()
                .ok()
                .and_then(|s| serde_json::from_str::<OAuthToken>(&s).ok())
                .is_some_and(|t| t.expires_within(margin))
    }

    /// The username Git should send with the token over HTTPS.
    pub fn git_username(&self) -> String {
        match (self.kind, self.method) {
            // GitLab wants this literal username for OAuth tokens.
            (ForgeKind::GitLab, SignInMethod::Browser) => "oauth2".into(),
            _ => self.username.clone(),
        }
    }

    /// The raw saved secret: a token, or an OAuth token as JSON.
    fn stored_secret(&self) -> Result<String, ForgeError> {
        let key = self.keyring_user();
        if keyring_available()
            && let Ok(token) =
                keyring::Entry::new(KEYRING_SERVICE, &key).and_then(|e| e.get_password())
        {
            return Ok(token);
        }
        read_token_file(&token_file_path())
            .remove(&key)
            .ok_or_else(|| ForgeError::Keyring(format!("no saved token for {key}")))
    }

    fn store_token(&self, token: &str) -> Result<(), ForgeError> {
        let key = self.keyring_user();
        if keyring_available() {
            keyring::Entry::new(KEYRING_SERVICE, &key)
                .and_then(|e| e.set_password(token))
                .map_err(keyring_error)?;
            // Don't leave an older copy in the file.
            remove_from_token_file(&token_file_path(), &key)
        } else {
            let path = token_file_path();
            let mut tokens = read_token_file(&path);
            tokens.insert(key, token.to_string());
            write_token_file(&path, &tokens)
        }
    }

    fn delete_token(&self) -> Result<(), ForgeError> {
        let key = self.keyring_user();
        if keyring_available() {
            match keyring::Entry::new(KEYRING_SERVICE, &key).and_then(|e| e.delete_credential()) {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => return Err(keyring_error(e)),
            }
        }
        remove_from_token_file(&token_file_path(), &key)
    }
}

/// Where tokens are kept on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenStorage {
    /// The desktop's Secret Service (KWallet, GNOME Keyring, KeePassXC).
    SystemKeyring,
    /// A file only the current user can read.
    File(PathBuf),
}

pub fn token_storage() -> TokenStorage {
    if keyring_available() {
        TokenStorage::SystemKeyring
    } else {
        TokenStorage::File(token_file_path())
    }
}

fn keyring_available() -> bool {
    keyring::Entry::store_status().is_ok()
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mergewell")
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

fn keyring_error(e: keyring::Error) -> ForgeError {
    ForgeError::Keyring(e.to_string())
}

/// The REST API root for a forge instance.
pub fn api_base(kind: ForgeKind, host: &str) -> String {
    match (kind, host) {
        (ForgeKind::GitHub, "github.com") => "https://api.github.com".into(),
        (ForgeKind::GitHub, h) => format!("https://{h}/api/v3"), // GitHub Enterprise
        (ForgeKind::GitLab, h) => format!("https://{h}/api/v4"),
        (ForgeKind::Forgejo, h) => format!("https://{h}/api/v1"),
    }
}

/// The page where the user creates a token, pre-filled where the forge
/// supports it.
pub fn token_page(kind: ForgeKind, host: &str) -> String {
    match kind {
        ForgeKind::GitHub => format!(
            "https://{host}/settings/tokens/new?description=Mergewell&scopes=repo,read:user,workflow"
        ),
        ForgeKind::GitLab => format!(
            "https://{host}/-/user_settings/personal_access_tokens?name=Mergewell&scopes=api,read_user,write_repository"
        ),
        ForgeKind::Forgejo => format!("https://{host}/user/settings/applications"),
    }
}

/// What to tick when creating the token.
pub fn token_hint(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "Scopes: repo, read:user, workflow (pre-selected on the page).",
        ForgeKind::GitLab => "Scopes: api, read_user, write_repository (pre-selected on the page).",
        ForgeKind::Forgejo => {
            "Under \"Generate new token\", give it read and write access to repository and read access to user."
        }
    }
}

/// The authorization header for a token on this forge.
pub fn auth_header(kind: ForgeKind, token: &str) -> (&'static str, String) {
    match kind {
        ForgeKind::GitHub | ForgeKind::GitLab => ("Authorization", format!("Bearer {token}")),
        ForgeKind::Forgejo => ("Authorization", format!("token {token}")),
    }
}

/// Checks a token against the forge and returns the account it belongs to.
/// Blocking; call off the UI thread.
pub fn verify_token(kind: ForgeKind, host: &str, token: &str) -> Result<Account, ForgeError> {
    let host = normalize_host(host);
    if host.is_empty() {
        return Err(ForgeError::Request {
            host,
            message: "enter the server's address".into(),
        });
    }
    let agent: Agent = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("mergewell/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let (name, value) = auth_header(kind, token.trim());
    let url = format!("{}/user", api_base(kind, &host));
    let mut resp = agent
        .get(&url)
        .header(name, &value)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| ForgeError::Request {
            host: host.clone(),
            message: e.to_string(),
        })?;
    match resp.status().as_u16() {
        200..=299 => {}
        401 | 403 => {
            return Err(ForgeError::Request {
                host,
                message: "the token was rejected (wrong, expired, or missing permissions)".into(),
            });
        }
        404 => {
            return Err(ForgeError::Request {
                host,
                message: format!("no {kind} API found here; check the address"),
            });
        }
        other => {
            return Err(ForgeError::Request {
                host,
                message: format!("HTTP {other}"),
            });
        }
    }
    // A web page instead of JSON means the address isn't the forge's API
    // (e.g. a redirect to a landing page).
    let is_json = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("json"));
    if !is_json {
        return Err(ForgeError::Request {
            host,
            message: format!("no {kind} API found here (got a web page); check the address"),
        });
    }
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| ForgeError::Request {
            host: host.clone(),
            message: format!("unexpected response: {e}"),
        })?;
    let username = username_from_user_json(&body).ok_or_else(|| ForgeError::Request {
        host: host.clone(),
        message: "unexpected response: no username in it".into(),
    })?;
    Ok(Account {
        kind,
        host,
        username,
        method: SignInMethod::Token,
    })
}

/// The username in a forge's `/user` response. GitHub has `login`, GitLab
/// has `username`, and Forgejo/Gitea have both (with the same value).
fn username_from_user_json(body: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct User {
        login: Option<String>,
        username: Option<String>,
    }
    let user: User = serde_json::from_str(body).ok()?;
    user.login
        .or(user.username)
        .filter(|name| !name.trim().is_empty())
}

/// `https://Git.Example.org/` → `git.example.org`.
pub fn normalize_host(input: &str) -> String {
    let s = input.trim();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    s.split('/').next().unwrap_or("").to_ascii_lowercase()
}

/// The saved accounts, backed by a JSON file plus the keyring.
#[derive(Debug, Clone, Default)]
pub struct AccountStore {
    path: PathBuf,
    accounts: Vec<Account>,
}

impl AccountStore {
    /// `~/.config/mergewell/accounts.json` (or `$XDG_CONFIG_HOME`).
    pub fn default_path() -> PathBuf {
        config_dir().join("accounts.json")
    }

    /// Loads the list; a missing or unreadable file means no accounts.
    pub fn load(path: PathBuf) -> Self {
        let accounts = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { path, accounts }
    }

    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    /// The account to use for `host`, if one is signed in.
    pub fn for_host(&self, host: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.host == host)
    }

    /// Saves an account and its token, replacing any account for the same
    /// user on the same host.
    pub fn add(&mut self, account: Account, token: &str) -> Result<(), ForgeError> {
        let secret = match account.method {
            SignInMethod::Token => token.trim().to_string(),
            SignInMethod::Browser => token.to_string(),
        };
        account.store_token(&secret)?;
        self.accounts
            .retain(|a| !(a.host == account.host && a.username == account.username));
        self.accounts.push(account);
        self.save()
    }

    /// Forgets an account and deletes its token from the keyring.
    pub fn remove(&mut self, account: &Account) -> Result<(), ForgeError> {
        account.delete_token()?;
        self.accounts.retain(|a| a != account);
        self.save()
    }

    fn save(&self) -> Result<(), ForgeError> {
        let io = |e: std::io::Error| ForgeError::Request {
            host: "local".into(),
            message: format!("couldn't save {}: {e}", self.path.display()),
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let json = serde_json::to_vec_pretty(&self.accounts).expect("accounts serialize");
        // Write then rename, so a crash can't leave a half-written file.
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(io)?;
        std::fs::rename(&tmp, &self.path).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_urls() {
        assert_eq!(
            normalize_host(" https://Git.Example.org/some/path "),
            "git.example.org"
        );
        assert_eq!(normalize_host("codeberg.org"), "codeberg.org");
        assert_eq!(
            api_base(ForgeKind::GitHub, "github.com"),
            "https://api.github.com"
        );
        assert_eq!(
            api_base(ForgeKind::GitHub, "ghe.corp"),
            "https://ghe.corp/api/v3"
        );
        assert_eq!(
            api_base(ForgeKind::GitLab, "gitlab.com"),
            "https://gitlab.com/api/v4"
        );
        assert_eq!(
            api_base(ForgeKind::Forgejo, "codeberg.org"),
            "https://codeberg.org/api/v1"
        );
        assert!(token_page(ForgeKind::GitHub, "github.com").contains("scopes=repo"));
        assert_eq!(auth_header(ForgeKind::Forgejo, "t").1, "token t");
    }

    #[test]
    fn account_list_round_trips_without_secrets() {
        let path =
            std::env::temp_dir().join(format!("mergewell-accounts-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut store = AccountStore::load(path.clone());
        assert!(store.accounts().is_empty());
        // Bypass the keyring: exercise only the file part.
        store.accounts.push(Account {
            kind: ForgeKind::Forgejo,
            host: "codeberg.org".into(),
            username: "me".into(),
            method: SignInMethod::Token,
        });
        store.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("codeberg.org") && !text.contains("token"));
        let loaded = AccountStore::load(path.clone());
        assert_eq!(loaded.accounts(), store.accounts());
        assert_eq!(loaded.for_host("codeberg.org").unwrap().username, "me");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reads_username_from_each_forge() {
        // GitHub
        assert_eq!(
            username_from_user_json(r#"{"login":"octo","id":1}"#).as_deref(),
            Some("octo")
        );
        // GitLab
        assert_eq!(
            username_from_user_json(r#"{"username":"lab","id":2}"#).as_deref(),
            Some("lab")
        );
        // Forgejo / Gitea / Codeberg: both fields
        assert_eq!(
            username_from_user_json(r#"{"id":3,"login":"berg","username":"berg","full_name":""}"#)
                .as_deref(),
            Some("berg")
        );
        assert_eq!(username_from_user_json(r#"{"id":4}"#), None);
        assert_eq!(username_from_user_json("not json"), None);
    }

    #[test]
    fn older_account_files_still_load() {
        let old = r#"[{"kind":"GitLab","host":"gitlab.com","username":"lab"}]"#;
        let accounts: Vec<Account> = serde_json::from_str(old).unwrap();
        assert_eq!(accounts[0].method, SignInMethod::Token);
        assert_eq!(accounts[0].git_username(), "lab");
        let browser = Account {
            method: SignInMethod::Browser,
            ..accounts[0].clone()
        };
        assert_eq!(browser.git_username(), "oauth2");
    }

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

    /// Stores, reads and deletes a token in whichever storage this machine
    /// uses (keyring or token file). Uses the real config dir, then cleans up.
    /// `cargo test -p mergewell-forge storage_round -- --ignored`
    #[test]
    #[ignore]
    fn storage_round_trip() {
        let account = Account {
            kind: ForgeKind::GitHub,
            host: "example.invalid".into(),
            username: "mergewell-test".into(),
            method: SignInMethod::Token,
        };
        account.store_token("secret-123").unwrap();
        assert_eq!(account.token().unwrap(), "secret-123");
        account.delete_token().unwrap();
        assert!(account.token().is_err());
        account.delete_token().unwrap(); // deleting twice is fine
        println!("storage: {:?}", token_storage());
    }

    /// Verifies the real `gh` token against GitHub.
    #[test]
    #[ignore]
    fn verifies_a_real_github_token() {
        let Ok(token) = std::env::var("GITHUB_TOKEN") else {
            return;
        };
        let account = verify_token(ForgeKind::GitHub, "github.com", &token).unwrap();
        assert_eq!(account.host, "github.com");
        assert!(!account.username.is_empty());
        assert!(verify_token(ForgeKind::GitHub, "github.com", "bad-token").is_err());
    }
}
