use std::cell::{Cell, RefCell};

use super::*;
use crate::test_server::Server;

/// GitHub, as far as this goes.
#[derive(Default)]
struct Memory {
    files: RefCell<Vec<Vec<u8>>>,
    /// Answer with the file before the latest this many times.
    behind: Cell<usize>,
    /// Something else writes just before the next write.
    interrupt: RefCell<Option<Vec<u8>>>,
}

impl Shelf for Memory {
    fn read(&self) -> Result<Option<(Vec<u8>, String)>> {
        let files = self.files.borrow();
        let mut at = files.len();
        if self.behind.get() > 0 {
            self.behind.set(self.behind.get() - 1);
            at -= 1;
        }
        Ok(files[..at].last().map(|f| (f.clone(), at.to_string())))
    }

    fn write(&self, file: &[u8], version: Option<&str>) -> Result<bool> {
        self.files.borrow_mut().extend(self.interrupt.take());
        let latest = self.files.borrow().len().to_string();
        if version != Some(latest.as_str()) {
            return Ok(false);
        }
        self.files.borrow_mut().push(file.to_vec());
        Ok(true)
    }
}

/// A device: its accounts are in memory instead of the keyring.
struct Device {
    code: SyncCode,
    state: State,
    accounts: BTreeMap<String, Option<String>>,
    waiting: Vec<String>,
}

fn parts(id: &str) -> (String, String) {
    let (user, host) = id.split_once('@').unwrap();
    (user.into(), host.into())
}

fn local(id: &str, token: &Option<String>) -> Local {
    let (username, host) = parts(id);
    Local {
        account: Account {
            kind: ForgeKind::Forgejo,
            host,
            username,
            method: match token {
                Some(_) => SignInMethod::Token,
                None => SignInMethod::Browser,
            },
        },
        token: token.clone(),
    }
}

impl Device {
    fn new(code: &SyncCode, accounts: &[(&str, Option<&str>)]) -> Self {
        let nothing = code.seal(&Logins::default()).unwrap();
        let mut device = Self {
            code: code.clone(),
            state: State::new(code, &nothing),
            accounts: BTreeMap::new(),
            waiting: Vec::new(),
        };
        for (id, token) in accounts {
            device.set(id, *token);
        }
        device
    }

    fn set(&mut self, id: &str, token: Option<&str>) {
        self.accounts.insert(id.into(), token.map(str::to_string));
    }

    fn exchange(&self, shelf: &Memory) -> Result<Exchange> {
        let accounts: Vec<_> = self.accounts.iter().map(|(id, t)| local(id, t)).collect();
        let state = self.state.clone();
        exchange(&self.code, state, &accounts, shelf, Duration::ZERO)
    }

    fn sync(&mut self, shelf: &Memory) {
        let found = self.exchange(shelf).unwrap();
        self.state = found.next_state(Some(&self.state)).unwrap();
        for account in found.remove {
            self.accounts.remove(&account_id(&account));
        }
        for (account, token) in found.add {
            self.accounts.insert(account_id(&account), Some(token));
        }
        let waiting = found.listed.iter().map(|w| id(&w.username, &w.host));
        self.waiting = waiting
            .filter(|id| !self.accounts.contains_key(id))
            .collect();
    }

    fn has(&self) -> Vec<(&str, Option<&str>)> {
        let accounts = self.accounts.iter();
        accounts
            .map(|(id, t)| (id.as_str(), t.as_deref()))
            .collect()
    }
}

const GITHUB: (&str, Option<&str>) = ("ines@github.com", None);

fn world() -> (SyncCode, Memory) {
    let code = SyncCode::new("ines").unwrap();
    let shelf = Memory::default();
    let empty = code.seal(&Logins::default()).unwrap();
    shelf.files.borrow_mut().push(empty);
    (code, shelf)
}

#[test]
fn a_new_device_gets_everything_but_browser_sign_ins() {
    let (code, shelf) = world();
    let mut laptop = Device::new(
        &code,
        &[
            GITHUB,
            ("i@codeberg.org", Some("cb")),
            ("i@gitlab.com", None),
        ],
    );
    let mut phone = Device::new(&code, &[GITHUB, ("me@git.example.org", Some("own"))]);
    laptop.sync(&shelf);
    phone.sync(&shelf);
    laptop.sync(&shelf);
    assert_eq!(
        phone.has(),
        [
            ("i@codeberg.org", Some("cb")),
            GITHUB,
            ("me@git.example.org", Some("own"))
        ]
    );
    assert_eq!(phone.waiting, ["i@gitlab.com"]);
    assert_eq!(laptop.accounts.len(), 4);
    assert_eq!(laptop.waiting, [""; 0]);

    // Nothing new, so nothing is written.
    let written = shelf.files.borrow().len();
    laptop.sync(&shelf);
    phone.sync(&shelf);
    assert_eq!(shelf.files.borrow().len(), written);

    // Signing in there takes it off the list, and doesn't disturb this one.
    phone.set("i@gitlab.com", None);
    phone.sync(&shelf);
    assert_eq!(phone.waiting, [""; 0]);
}

#[test]
fn changes_and_removals_travel() {
    let (code, shelf) = world();
    let start = [
        GITHUB,
        ("a@codeberg.org", Some("1")),
        ("b@codeberg.org", Some("1")),
        ("c@gitlab.com", None),
    ];
    let mut laptop = Device::new(&code, &start);
    laptop.sync(&shelf);
    let mut phone = Device::new(&code, &[GITHUB, ("c@gitlab.com", None)]);
    phone.sync(&shelf);

    laptop.set("a@codeberg.org", Some("2"));
    phone.accounts.remove("b@codeberg.org");
    phone.accounts.remove("c@gitlab.com");
    phone.sync(&shelf);
    laptop.sync(&shelf);
    phone.sync(&shelf);
    let now = [("a@codeberg.org", Some("2")), GITHUB];
    assert_eq!(laptop.has(), now);
    assert_eq!(phone.has(), now);
    assert_eq!(phone.waiting, [""; 0]);

    // Added again later, it's a new one.
    laptop.set("b@codeberg.org", Some("3"));
    laptop.sync(&shelf);
    phone.sync(&shelf);
    assert_eq!(phone.accounts["b@codeberg.org"].as_deref(), Some("3"));
}

#[test]
fn changes_on_both_sides_settle() {
    let (code, shelf) = world();
    let both = [GITHUB, ("a@codeberg.org", Some("1"))];
    let mut laptop = Device::new(&code, &both);
    let mut phone = Device::new(&code, &both);
    laptop.sync(&shelf);
    phone.sync(&shelf);

    // The first to sync wins, and then it stays that way.
    laptop.set("a@codeberg.org", Some("laptop"));
    phone.set("a@codeberg.org", Some("phone"));
    for _ in 0..2 {
        phone.sync(&shelf);
        laptop.sync(&shelf);
    }
    assert_eq!(laptop.accounts["a@codeberg.org"].as_deref(), Some("phone"));
    assert_eq!(laptop.has(), phone.has());

    // Removed there but given a new token here: it's still wanted.
    laptop.accounts.remove("a@codeberg.org");
    phone.set("a@codeberg.org", Some("new"));
    laptop.sync(&shelf);
    phone.sync(&shelf);
    laptop.sync(&shelf);
    assert_eq!(laptop.has(), [("a@codeberg.org", Some("new")), GITHUB]);

    // A browser sign-in is never replaced by another device's token.
    phone.set("a@codeberg.org", None);
    laptop.set("a@codeberg.org", Some("newer"));
    laptop.sync(&shelf);
    phone.sync(&shelf);
    laptop.sync(&shelf);
    assert_eq!(phone.accounts["a@codeberg.org"], None);
    assert_eq!(laptop.accounts["a@codeberg.org"].as_deref(), Some("newer"));
}

#[test]
fn the_account_the_logins_are_on_stays() {
    let (code, shelf) = world();
    let mut laptop = Device::new(&code, &[GITHUB]);
    let mut phone = Device::new(&code, &[GITHUB]);
    laptop.sync(&shelf);
    phone.sync(&shelf);
    // As if a device without it could sync.
    laptop.accounts.clear();
    laptop.sync(&shelf);
    phone.sync(&shelf);
    assert_eq!(phone.has(), [GITHUB]);
}

#[test]
fn forgetting_one_to_sign_in_to() {
    let (code, shelf) = world();
    let mut laptop = Device::new(&code, &[GITHUB, ("i@gitlab.com", None)]);
    let mut phone = Device::new(&code, &[GITHUB]);
    laptop.sync(&shelf);
    phone.sync(&shelf);
    assert_eq!(phone.waiting, ["i@gitlab.com"]);
    // While a sync is running, too.
    let found = phone.exchange(&shelf).unwrap();
    phone.state.here.insert("i@gitlab.com".into());
    phone.state = found.next_state(Some(&phone.state)).unwrap();
    phone.sync(&shelf);
    assert_eq!(phone.waiting, [""; 0]);
    laptop.sync(&shelf);
    assert_eq!(laptop.has(), [GITHUB]);
}

#[test]
fn others_writing_and_old_answers() {
    let (code, shelf) = world();
    let mut laptop = Device::new(&code, &[GITHUB, ("a@codeberg.org", Some("1"))]);
    let mut phone = Device::new(&code, &[GITHUB]);
    laptop.sync(&shelf);
    phone.sync(&shelf);

    // The laptop gets in between the phone's reading and writing.
    let files = shelf.files.borrow().clone();
    laptop.set("b@codeberg.org", Some("1"));
    laptop.sync(&shelf);
    let laptops = shelf.files.borrow().last().unwrap().clone();
    *shelf.files.borrow_mut() = files;
    *shelf.interrupt.borrow_mut() = Some(laptops);
    phone.set("c@codeberg.org", Some("1"));
    phone.sync(&shelf);
    assert_eq!(phone.accounts.len(), 4);
    laptop.sync(&shelf);
    assert_eq!(laptop.has(), phone.has());

    // GitHub is behind for a moment: that isn't somebody removing things.
    phone.set("d@codeberg.org", Some("1"));
    phone.sync(&shelf);
    shelf.behind.set(2);
    phone.sync(&shelf);
    assert_eq!(phone.accounts.len(), 5);
    // And if it stays that way, nothing is touched.
    shelf.behind.set(100);
    let e = phone.exchange(&shelf).unwrap_err().to_string();
    assert!(e.contains("older copy"), "{e}");
}

#[test]
fn a_sync_that_was_overtaken_is_dropped() {
    let (code, shelf) = world();
    let mut phone = Device::new(&code, &[GITHUB]);
    let found = phone.exchange(&shelf).unwrap();
    assert!(found.next_state(None).is_none());
    phone.sync(&shelf);
    assert!(found.next_state(Some(&phone.state)).is_none());
}

#[test]
fn only_the_key_opens_it() {
    let code = SyncCode::new("Ines").unwrap();
    let logins = Logins {
        counter: 3,
        accounts: BTreeMap::from([(
            "i@codeberg.org".into(),
            Login {
                kind: ForgeKind::Forgejo,
                host: "codeberg.org".into(),
                username: "i".into(),
                token: Some("very-secret-token".into()),
            },
        )]),
    };
    let file = code.seal(&logins).unwrap();
    for word in ["very-secret-token", "codeberg"] {
        let found = file.windows(word.len()).any(|w| w == word.as_bytes());
        assert!(!found, "{word} is readable");
    }
    assert!(code.open(&file).unwrap() == logins);
    assert_ne!(code.seal(&logins).unwrap(), file, "a nonce was reused");
    // Every byte counts.
    for i in 0..file.len() {
        let mut changed = file.clone();
        changed[i] ^= 1;
        assert!(code.open(&changed).is_err(), "byte {i}");
        assert!(code.open(&file[..i]).is_err());
    }
    let other = SyncCode {
        owner: "tomas".into(),
        ..code.clone()
    };
    assert!(other.open(&file).is_err());
    let e = SyncCode::new("Ines").unwrap().open(&file).err().unwrap();
    assert!(e.to_string().contains("doesn't fit"), "{e}");
}

#[test]
fn codes_survive_being_copied() {
    let code = SyncCode::new("ines-m").unwrap();
    let text = code.to_text();
    assert!(SyncCode::parse(&format!(" {text}\n")).unwrap() == code);
    assert!(!format!("{code:?}").contains(&text[text.len() - 20..]));
    for bad in [
        "",
        "https://example.com",
        "mergewell-sync:1:ines",
        "mergewell-sync:1:ines:c2hvcnQ",
        "mergewell-sync:1:../x:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        &text[..text.len() - 1],
    ] {
        assert!(SyncCode::parse(bad).is_err(), "{bad}");
    }
    let e = SyncCode::parse("mergewell-sync:2:x").unwrap_err();
    assert!(e.to_string().contains("newer Mergewell"));
}

#[test]
fn talks_to_github() {
    let file = STANDARD.encode("sealed");
    let read = format!(
        r#"{{"content":"{}\n{}","sha":"v1"}}"#,
        &file[..4],
        &file[4..]
    );
    let private = r#"{"private":true}"#;
    let server = Server::start(&[
        (404, r#"{"message":"Not Found"}"#),
        (201, private),
        (200, private),
        (404, r#"{"message":"Not Found"}"#),
        (200, private),
        (201, "{}"),
        (200, &read),
        (200, private),
        (409, r#"{"message":"does not match"}"#),
        (200, r#"{"private":false}"#),
    ]);
    let shelf = GitHubShelf::at(server.url.clone(), "ines", "t");
    shelf.create().unwrap();
    assert!(shelf.read().unwrap().is_none());
    assert!(shelf.write(b"sealed", None).unwrap());
    assert_eq!(
        shelf.read().unwrap().unwrap(),
        (b"sealed".to_vec(), "v1".into())
    );
    assert!(!shelf.write(b"sealed", Some("v1")).unwrap());
    let e = shelf.write(b"sealed", Some("v1")).unwrap_err().to_string();
    assert!(e.contains("isn't private"), "{e}");

    let sent = server.finish();
    let what: Vec<_> = sent.iter().map(|s| s.what.as_str()).collect();
    let repo = "GET /repos/ines/mergewell-sync";
    let get = "GET /repos/ines/mergewell-sync/contents/accounts.sealed";
    let put = "PUT /repos/ines/mergewell-sync/contents/accounts.sealed";
    assert_eq!(
        what,
        [
            repo,
            "POST /user/repos",
            repo,
            get,
            repo,
            put,
            get,
            repo,
            put,
            repo
        ]
    );
    assert_eq!(sent[1].body["private"], true);
    assert_eq!(sent[5].body["content"], file);
    assert!(sent[5].body.get("sha").is_none());
    assert_eq!(sent[8].body["sha"], "v1");
    assert!(sent.iter().all(|s| s.auth == "Bearer t"));
}
