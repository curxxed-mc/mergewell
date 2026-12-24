//! The same logins on every device, without a server of our own.
//!
//! The accounts, with the tokens the user pasted, are encrypted here and
//! kept as a file in a private repository on the user's own GitHub account.
//! The key is only ever on the devices: a new one gets it from a code shown
//! by another ([`SyncCode`]). GitHub never sees anything but the result.
//!
//! Browser sign-ins are listed without their token. Renewing one can end the
//! copy another device has, so each device signs in for itself.
//!
//! Syncing is an [`exchange`](LoginSync::exchange) over the network, off the
//! UI thread, and then [`finish`](LoginSync::finish) where the accounts are.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ureq::Agent;

use crate::accounts::{Account, AccountStore, SignInMethod, api_base, auth_header};
use crate::http::api_message;
use crate::{ForgeError, ForgeKind, secrets};

/// The repository made for this on the user's account.
pub const REPOSITORY: &str = "mergewell-sync";
const FILE: &str = "accounts.sealed";
const HOST: &str = "github.com";
const README: &str = "Mergewell keeps your logins here, encrypted, so your devices can share them. \
                      Only your devices have the key. Keep this repository private.";

/// What the key is saved as. Accounts are saved as `user@host`.
const KEY: &str = "sync-key";
const MAGIC: &[u8] = b"mergewell-sync 1\n";
const NONCE: usize = 24;

/// How often to try when another device writes at the same moment, or GitHub
/// hasn't caught up with the last change yet.
const TRIES: usize = 5;

type Result<T> = std::result::Result<T, ForgeError>;

fn problem(message: impl Into<String>) -> ForgeError {
    ForgeError::Sync(message.into())
}

/// Everything another device needs to join. Whoever has it can read the
/// logins, if they can get at the repository too.
#[derive(Clone, PartialEq, Eq)]
pub struct SyncCode {
    /// The GitHub account the repository is on.
    pub owner: String,
    key: [u8; 32],
}

impl std::fmt::Debug for SyncCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyncCode({}, ***)", self.owner)
    }
}

impl SyncCode {
    fn new(owner: &str) -> Result<Self> {
        Ok(Self {
            owner: owner.to_string(),
            key: random()?,
        })
    }

    /// The text to show as a QR code, or to copy. Not a link, so scanning it
    /// with something else doesn't send it anywhere.
    pub fn to_text(&self) -> String {
        format!(
            "mergewell-sync:1:{}:{}",
            self.owner,
            URL_SAFE_NO_PAD.encode(self.key)
        )
    }

    pub fn parse(text: &str) -> Result<Self> {
        let wrong = || problem("That isn't a Mergewell sync code.");
        let rest = text
            .trim()
            .strip_prefix("mergewell-sync:")
            .ok_or_else(wrong)?;
        let rest = rest.strip_prefix("1:").ok_or_else(|| {
            problem("That code is from a newer Mergewell. Update this one first.")
        })?;
        let (owner, key) = rest.split_once(':').ok_or_else(wrong)?;
        let named = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if owner.is_empty() || !owner.chars().all(named) {
            return Err(wrong());
        }
        let key = URL_SAFE_NO_PAD.decode(key).map_err(|_| wrong())?;
        Ok(Self {
            owner: owner.to_string(),
            key: key.try_into().map_err(|_| wrong())?,
        })
    }

    /// The owner is part of what's checked, so a file can't be passed off as
    /// another account's.
    fn about(&self) -> Vec<u8> {
        [MAGIC, self.owner.to_ascii_lowercase().as_bytes()].concat()
    }

    fn seal(&self, logins: &Logins) -> Result<Vec<u8>> {
        let failed = |_| problem("Couldn't encrypt the logins.");
        let plain = serde_json::to_vec(logins).map_err(|e| problem(e.to_string()))?;
        let nonce: [u8; NONCE] = random()?;
        let aad = self.about();
        let payload = Payload {
            msg: &plain,
            aad: &aad,
        };
        let sealed = XChaCha20Poly1305::new(&self.key.into())
            .encrypt(&nonce.into(), payload)
            .map_err(failed)?;
        Ok([MAGIC, &nonce, &sealed].concat())
    }

    fn open(&self, file: &[u8]) -> Result<Logins> {
        let rest = file.strip_prefix(MAGIC).ok_or_else(|| {
            problem("The synced logins were saved by a newer Mergewell, or are damaged.")
        })?;
        let (nonce, sealed) = rest
            .split_first_chunk::<NONCE>()
            .ok_or_else(|| problem("The synced logins are damaged."))?;
        let aad = self.about();
        let payload = Payload {
            msg: sealed,
            aad: &aad,
        };
        let plain = XChaCha20Poly1305::new(&self.key.into())
            .decrypt(&(*nonce).into(), payload)
            .map_err(|_| {
                problem("This device's sync code doesn't fit any more. Get the new one from a device that still syncs.")
            })?;
        serde_json::from_slice(&plain).map_err(|_| problem("The synced logins are damaged."))
    }
}

/// From the operating system.
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|e| problem(format!("This device has no random numbers to give: {e}")))?;
    Ok(bytes)
}

/// What's in the file.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct Logins {
    /// Goes up with every change, so an old copy is noticed.
    counter: u64,
    accounts: BTreeMap<String, Login>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Login {
    kind: ForgeKind,
    host: String,
    username: String,
    /// `None` for a browser sign-in.
    token: Option<String>,
}

/// An account on this device, with its token if it's a pasted one.
struct Local {
    account: Account,
    token: Option<String>,
}

fn id(username: &str, host: &str) -> String {
    format!("{username}@{host}")
}

fn account_id(a: &Account) -> String {
    id(&a.username, &a.host)
}

/// What this device remembers of the last time. No secrets in the clear.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    owner: String,
    /// The file as it was, still encrypted.
    last: String,
    /// The accounts that were on this device then. One that's gone since was
    /// removed by the user.
    here: BTreeSet<String>,
}

/// An account another device signed in to with its browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub kind: ForgeKind,
    pub host: String,
    pub username: String,
}

/// What an [`exchange`](LoginSync::exchange) found out.
#[derive(Clone)]
pub struct Exchange {
    before: State,
    after: State,
    /// The tokens this device had, to notice changes made meanwhile.
    seen: BTreeMap<String, Option<String>>,
    add: Vec<(Account, String)>,
    remove: Vec<Account>,
    listed: Vec<Waiting>,
}

impl std::fmt::Debug for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Exchange(+{}, -{})", self.add.len(), self.remove.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Synced {
    /// Accounts on this device were added, changed or removed.
    pub changed: bool,
    /// To sign in to here as well.
    pub waiting: Vec<Waiting>,
}

/// Syncing on this device. Off until it's [started](Self::start) or
/// [joined](Self::join).
#[derive(Debug, Clone)]
pub struct LoginSync {
    path: PathBuf,
}

impl LoginSync {
    /// Remembers what it needs in a file next to the list of accounts.
    pub fn beside(accounts: &AccountStore) -> Self {
        Self {
            path: accounts.path().with_file_name("sync.json"),
        }
    }

    /// Whether the logins are kept on this account, so that syncing can't go
    /// on without it.
    pub fn is_on(&self, account: &Account) -> bool {
        account.host == HOST
            && self
                .owner()
                .is_some_and(|owner| owner.eq_ignore_ascii_case(&account.username))
    }

    /// The GitHub account the logins are kept on, if syncing is on.
    pub fn owner(&self) -> Option<String> {
        self.state().map(|s| s.owner)
    }

    /// The code for another device.
    pub fn code(&self) -> Result<SyncCode> {
        let owner = self.owner().ok_or_else(|| problem("Syncing is off."))?;
        SyncCode::parse(&secrets::get(KEY)?).and_then(|code| {
            if code.owner == owner {
                Ok(code)
            } else {
                Err(problem("The saved sync code is another account's."))
            }
        })
    }

    /// Starts syncing, with a new key, on this GitHub account. Refuses if
    /// there are synced logins there already, unless they're to be replaced.
    pub fn start(&self, on: &Account, replace: bool) -> Result<()> {
        if (on.kind, on.host.as_str()) != (ForgeKind::GitHub, HOST) {
            return Err(problem("Logins can only be kept on github.com."));
        }
        let shelf = GitHubShelf::new(on)?;
        shelf.create()?;
        let old = shelf.read()?;
        if old.is_some() && !replace {
            return Err(ForgeError::AlreadySyncing(on.username.clone()));
        }
        let code = SyncCode::new(&on.username)?;
        let file = code.seal(&Logins::default())?;
        // First here: nobody could read the file if saving the key failed.
        secrets::set(KEY, &code.to_text())?;
        if !shelf.write(&file, old.as_ref().map(|(_, version)| version.as_str()))? {
            return Err(problem("Another device is setting this up too. Try again."));
        }
        self.save(&State::new(&code, &file))
    }

    /// Joins the devices that `code` is from. `accounts` has to have the
    /// GitHub account the logins are kept on.
    pub fn join(&self, code: &SyncCode, accounts: &[Account]) -> Result<()> {
        let shelf = GitHubShelf::new(storage(accounts, &code.owner)?)?;
        let (file, _) = shelf.read()?.ok_or_else(gone)?;
        code.open(&file)?;
        secrets::set(KEY, &code.to_text())?;
        // As if nothing was seen yet, so this device's accounts are added.
        let nothing = code.seal(&Logins::default())?;
        self.save(&State::new(code, &nothing))
    }

    /// Changes the key. The other devices are out until they get the new
    /// code; what they have already, they keep.
    pub fn change_code(&self, accounts: &[Account]) -> Result<()> {
        let mut state = self.state().ok_or_else(|| problem("Syncing is off."))?;
        let old = self.code()?;
        let shelf = GitHubShelf::new(storage(accounts, &old.owner)?)?;
        let (file, version) = shelf.read()?.ok_or_else(gone)?;
        let mut logins = old.open(&file)?;
        let last = old.open(&decode(&state.last)?)?;
        logins.counter = logins.counter.max(last.counter) + 1;
        let new = SyncCode::new(&old.owner)?;
        let file = new.seal(&logins)?;
        state.last = STANDARD.encode(new.seal(&last)?);
        if !shelf.write(&file, Some(&version))? {
            return Err(problem("Another device just synced. Try again."));
        }
        secrets::set(KEY, &new.to_text())?;
        self.save(&state)
    }

    /// Stops syncing on this device. Its accounts stay, and so do the other
    /// devices and what's on GitHub.
    pub fn stop(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(problem(format!("Couldn't turn syncing off: {e}")));
            }
            _ => {}
        }
        secrets::delete(KEY)
    }

    /// Takes an account off the list of ones to sign in to, on every device,
    /// the next time this one syncs.
    pub fn forget(&self, waiting: &Waiting) -> Result<()> {
        let Some(mut state) = self.state() else {
            return Ok(());
        };
        // The same as having had it and removed it.
        state.here.insert(id(&waiting.username, &waiting.host));
        self.save(&state)
    }

    /// Sends this device's changes and gets the others'. Changes nothing
    /// here yet. Blocking; `None` if syncing is off.
    pub fn exchange(&self, accounts: &[Account]) -> Result<Option<Exchange>> {
        let Some(state) = self.state() else {
            return Ok(None);
        };
        let code = self.code()?;
        let shelf = GitHubShelf::new(storage(accounts, &code.owner)?)?;
        let local = accounts
            .iter()
            .map(|a| {
                Ok(Local {
                    token: pasted_token(a)?,
                    account: a.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        exchange(&code, state, &local, &shelf, Duration::from_millis(1500)).map(Some)
    }

    /// Makes the changes that were found. An account the user changed since
    /// is left alone, and synced the next time.
    pub fn finish(&self, store: &mut AccountStore, found: Exchange) -> Result<Synced> {
        let now = self.state();
        let Some(next) = found.next_state(now.as_ref()) else {
            // Turned off, or synced by something else, in the meantime.
            return Ok(Synced::default());
        };
        let same = |store: &AccountStore, id: &str| -> Result<bool> {
            let now = store.accounts().iter().find(|a| account_id(a) == id);
            let now = now.map(pasted_token).transpose()?;
            Ok(now.as_ref() == found.seen.get(id))
        };
        let mut changed = false;
        for account in &found.remove {
            if same(store, &account_id(account))? {
                store.remove(account)?;
                changed = true;
            }
        }
        for (account, token) in &found.add {
            if same(store, &account_id(account))? {
                store.add(account.clone(), token)?;
                changed = true;
            }
        }
        // Last: if any of that failed, the next sync finds it again.
        self.save(&next)?;
        let here: BTreeSet<_> = store.accounts().iter().map(account_id).collect();
        let waiting = found.listed.into_iter();
        Ok(Synced {
            changed,
            waiting: waiting
                .filter(|w| !here.contains(&id(&w.username, &w.host)))
                .collect(),
        })
    }

    fn state(&self) -> Option<State> {
        serde_json::from_slice(&std::fs::read(&self.path).ok()?).ok()
    }

    fn save(&self, state: &State) -> Result<()> {
        let failed = |e: std::io::Error| problem(format!("{}: {e}", self.path.display()));
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(failed)?;
        }
        let text = serde_json::to_vec_pretty(state).map_err(|e| problem(e.to_string()))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(failed)?;
        std::fs::rename(&tmp, &self.path).map_err(failed)
    }
}

impl State {
    fn new(code: &SyncCode, last: &[u8]) -> Self {
        Self {
            owner: code.owner.clone(),
            last: STANDARD.encode(last),
            here: BTreeSet::new(),
        }
    }
}

impl Exchange {
    /// What to remember, if this still follows from what's remembered `now`.
    fn next_state(&self, now: Option<&State>) -> Option<State> {
        let now = now.filter(|n| n.owner == self.before.owner && n.last == self.before.last)?;
        let mut next = self.after.clone();
        // Forgotten while this ran: for the next time.
        next.here
            .extend(now.here.difference(&self.before.here).cloned());
        Some(next)
    }
}

fn pasted_token(account: &Account) -> Result<Option<String>> {
    match account.method {
        SignInMethod::Token => account.token().map(Some),
        SignInMethod::Browser => Ok(None),
    }
}

fn storage<'a>(accounts: &'a [Account], owner: &str) -> Result<&'a Account> {
    accounts
        .iter()
        .find(|a| a.host == HOST && a.username.eq_ignore_ascii_case(owner))
        .ok_or_else(|| {
            problem(format!(
                "Sign in to GitHub as @{owner} on this device first. The logins are kept there."
            ))
        })
}

fn decode(text: &str) -> Result<Vec<u8>> {
    let text: String = text.split_whitespace().collect();
    STANDARD
        .decode(text)
        .map_err(|_| problem("The synced logins are damaged."))
}

fn gone() -> ForgeError {
    problem(format!(
        "There are no synced logins on GitHub any more. Turn syncing off and on again to make a new \"{REPOSITORY}\"."
    ))
}

/// Where the file is kept.
trait Shelf {
    /// The file and its version.
    fn read(&self) -> Result<Option<(Vec<u8>, String)>>;
    /// `false` if `version` isn't the latest any more.
    fn write(&self, file: &[u8], version: Option<&str>) -> Result<bool>;
}

fn exchange(
    code: &SyncCode,
    before: State,
    local: &[Local],
    shelf: &impl Shelf,
    pause: Duration,
) -> Result<Exchange> {
    let base = code.open(&decode(&before.last)?)?;
    let storage = id(&code.owner, HOST);
    for attempt in 0..TRIES {
        if attempt > 0 {
            std::thread::sleep(pause);
        }
        let (file, version) = shelf.read()?.ok_or_else(gone)?;
        let theirs = code.open(&file)?;
        // GitHub can be a moment behind.
        if theirs.counter < base.counter {
            continue;
        }
        let mut merged = merge(&base, &before.here, local, &theirs, &storage);
        let mut last = file;
        if merged.accounts != theirs.accounts {
            let ours = Logins {
                counter: theirs.counter + 1,
                accounts: merged.accounts.clone(),
            };
            last = code.seal(&ours)?;
            if !shelf.write(&last, Some(&version))? {
                continue;
            }
        }
        let mut here: BTreeSet<_> = local.iter().map(|l| account_id(&l.account)).collect();
        for account in &merged.remove {
            here.remove(&account_id(account));
        }
        here.extend(merged.add.iter().map(|(a, _)| account_id(a)));
        merged.accounts.retain(|_, login| login.token.is_none());
        return Ok(Exchange {
            after: State {
                owner: before.owner.clone(),
                last: STANDARD.encode(last),
                here,
            },
            before,
            seen: local
                .iter()
                .map(|l| (account_id(&l.account), l.token.clone()))
                .collect(),
            add: merged.add,
            remove: merged.remove,
            listed: merged
                .accounts
                .into_values()
                .map(|l| Waiting {
                    kind: l.kind,
                    host: l.host,
                    username: l.username,
                })
                .collect(),
        });
    }
    Err(problem(
        "GitHub keeps returning an older copy of your logins than this device has seen, or other devices are syncing. Nothing was changed. Try again in a minute.",
    ))
}

struct Merged {
    accounts: BTreeMap<String, Login>,
    add: Vec<(Account, String)>,
    remove: Vec<Account>,
}

/// Brings together what changed here and elsewhere since `base`. If the same
/// thing changed on both sides, what was synced first stays.
fn merge(
    base: &Logins,
    here: &BTreeSet<String>,
    local: &[Local],
    theirs: &Logins,
    storage: &str,
) -> Merged {
    let mut merged = Merged {
        accounts: theirs.accounts.clone(),
        add: Vec::new(),
        remove: Vec::new(),
    };
    let ours: BTreeMap<_, _> = local.iter().map(|l| (account_id(&l.account), l)).collect();
    let add = |login: &Login, token: &String| {
        let account = Account {
            kind: login.kind,
            host: login.host.clone(),
            username: login.username.clone(),
            method: SignInMethod::Token,
        };
        (account, token.clone())
    };
    for (id, login) in &theirs.accounts {
        if ours.contains_key(id) {
            continue;
        }
        if here.contains(id) {
            // Removed on this device.
            merged.accounts.remove(id);
        } else if let Some(token) = &login.token {
            merged.add.push(add(login, token));
        }
    }
    for (id, l) in ours {
        let was = base.accounts.get(&id);
        let was_token = was.and_then(|b| b.token.as_ref());
        match theirs.accounts.get(&id) {
            None => {
                // This device needs the account that the logins are kept on.
                let removed = was.is_some() && id != storage;
                if removed && (l.token.is_none() || l.token.as_ref() == was_token) {
                    merged.remove.push(l.account.clone());
                } else {
                    let login = Login {
                        kind: l.account.kind,
                        host: l.account.host.clone(),
                        username: l.account.username.clone(),
                        token: l.token.clone(),
                    };
                    merged.accounts.insert(id, login);
                }
            }
            Some(login) => match (&l.token, &login.token) {
                // Signed in with the browser here: that's this device's own.
                (None, _) => {}
                (Some(ours), Some(theirs)) if ours == theirs => {}
                (Some(_), Some(theirs)) if Some(theirs) != was_token => {
                    merged.add.push(add(login, theirs));
                }
                (Some(ours), _) => {
                    let token = Some(ours.clone());
                    merged.accounts.insert(
                        id,
                        Login {
                            token,
                            ..login.clone()
                        },
                    );
                }
            },
        }
    }
    merged
}

/// A file in the user's private repository, through GitHub's API.
struct GitHubShelf {
    agent: Agent,
    api: String,
    owner: String,
    auth: (&'static str, String),
}

#[derive(Deserialize)]
struct RepoAnswer {
    private: bool,
}

impl GitHubShelf {
    fn new(account: &Account) -> Result<Self> {
        let token = account.token()?;
        let api = api_base(ForgeKind::GitHub, HOST);
        Ok(Self::at(api, &account.username, &token))
    }

    fn at(api: String, owner: &str, token: &str) -> Self {
        Self {
            agent: Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(30)))
                .user_agent(concat!("mergewell/", env!("CARGO_PKG_VERSION")))
                .build()
                .into(),
            api,
            owner: owner.to_string(),
            auth: auth_header(ForgeKind::GitHub, token),
        }
    }

    fn ask(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<(u16, serde_json::Value)> {
        let failed = |message: String| ForgeError::Request {
            host: HOST.into(),
            message,
        };
        let url = format!("{}{path}", self.api);
        let (name, value) = &self.auth;
        let accept = "application/vnd.github+json";
        let sent = match (method, body) {
            ("PUT", Some(body)) => self
                .agent
                .put(&url)
                .header(*name, value)
                .header("Accept", accept)
                .send_json(body),
            (_, Some(body)) => self
                .agent
                .post(&url)
                .header(*name, value)
                .header("Accept", accept)
                .send_json(body),
            (_, None) => self
                .agent
                .get(&url)
                .header(*name, value)
                .header("Accept", accept)
                .header("Cache-Control", "no-cache")
                .call(),
        };
        let mut answer = sent.map_err(|e| failed(e.to_string()))?;
        let status = answer.status().as_u16();
        let text = answer
            .body_mut()
            .read_to_string()
            .map_err(|e| failed(e.to_string()))?;
        match status {
            200..=299 => serde_json::from_str(&text)
                .map(|value| (status, value))
                .map_err(|e| failed(format!("unexpected response: {e}"))),
            404 | 409 | 422 => Ok((status, json!(api_message(&text)))),
            _ => Err(failed(format!("HTTP {status}: {}", api_message(&text)))),
        }
    }

    fn repo(&self) -> String {
        format!("/repos/{}/{REPOSITORY}", self.owner)
    }

    fn contents(&self) -> String {
        format!("{}/contents/{FILE}", self.repo())
    }

    /// Whether the repository is there. Never goes on with a public one.
    fn exists(&self) -> Result<bool> {
        let (status, answer) = self.ask("GET", &self.repo(), None)?;
        if status != 200 {
            return Ok(false);
        }
        match serde_json::from_value::<RepoAnswer>(answer) {
            Ok(RepoAnswer { private: true }) => Ok(true),
            _ => Err(problem(format!(
                "{}/{REPOSITORY} on GitHub isn't private. Make it private first.",
                self.owner
            ))),
        }
    }

    fn create(&self) -> Result<()> {
        if self.exists()? {
            return Ok(());
        }
        let body = json!({
            "name": REPOSITORY,
            "description": README,
            "private": true,
            "auto_init": true,
            "has_issues": false,
            "has_projects": false,
            "has_wiki": false,
        });
        let (status, answer) = self.ask("POST", "/user/repos", Some(body))?;
        if !(200..300).contains(&status) {
            return Err(problem(format!(
                "GitHub didn't let Mergewell make a private repository: {}",
                answer.as_str().unwrap_or("no reason given")
            )));
        }
        if self.exists()? { Ok(()) } else { Err(gone()) }
    }
}

impl Shelf for GitHubShelf {
    fn read(&self) -> Result<Option<(Vec<u8>, String)>> {
        #[derive(Deserialize)]
        struct File {
            content: String,
            sha: String,
        }
        let (status, answer) = self.ask("GET", &self.contents(), None)?;
        if status != 200 {
            return Ok(None);
        }
        let file: File = serde_json::from_value(answer).map_err(|_| gone())?;
        Ok(Some((decode(&file.content)?, file.sha)))
    }

    fn write(&self, file: &[u8], version: Option<&str>) -> Result<bool> {
        // Its owner can make it public at any time.
        if !self.exists()? {
            return Err(gone());
        }
        let mut body = json!({
            "message": "Sync logins",
            "content": STANDARD.encode(file),
        });
        if let Some(version) = version {
            body["sha"] = json!(version);
        }
        let (status, answer) = self.ask("PUT", &self.contents(), Some(body))?;
        match status {
            200..=299 => Ok(true),
            // Written by another device since it was read.
            409 => Ok(false),
            // The file is there, and wasn't when it was read.
            422 if version.is_none() => Ok(false),
            _ => Err(problem(format!(
                "GitHub didn't save the logins: {}",
                answer.as_str().unwrap_or("no reason given")
            ))),
        }
    }
}

#[cfg(test)]
mod tests;
