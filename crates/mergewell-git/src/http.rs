//! Git over HTTPS through `ureq` and rustls, the client the forge code uses.
//!
//! libgit2 is built without TLS or SSH of its own. It asks for its requests
//! here instead, on the thread that started the operation.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use base64::Engine;
use git2::transport::{Service, SmartSubtransport, Transport};
use ureq::ResponseExt;
use ureq::config::RedirectAuthHeaders;

use crate::{Error, Result};

/// The username and token to send, and the only host to send them to.
#[derive(Clone)]
pub struct Credential {
    /// With the port, if the address has one.
    pub host: String,
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("host", &self.host)
            .field("username", &self.username)
            .field("token", &"***")
            .finish()
    }
}

/// A running clone, fetch or push: how far it is, and a way to stop it.
#[derive(Debug, Default)]
pub struct Transfer {
    done: AtomicU64,
    total: AtomicU64,
    bytes: AtomicU64,
    cancelled: AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Objects or files, whichever is being worked on.
    pub done: u64,
    /// 0 until it's known.
    pub total: u64,
    pub bytes: u64,
}

impl Transfer {
    pub fn progress(&self) -> Progress {
        Progress {
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn set(&self, done: usize, total: usize) {
        self.done.store(done as u64, Ordering::Relaxed);
        self.total.store(total as u64, Ordering::Relaxed);
    }

    /// Stops at the next chunk of data. A silent server is given up on after
    /// [`SILENCE`].
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// How long a server may say nothing. Git servers send a sign of life every
/// few seconds while they work.
const SILENCE: Duration = Duration::from_secs(60);

/// What the requests of one operation share.
struct Session {
    credential: Option<Credential>,
    transfer: Arc<Transfer>,
    /// Why it failed. libgit2 only passes text along.
    failure: Mutex<Option<Error>>,
}

impl Session {
    fn failure(&self) -> MutexGuard<'_, Option<Error>> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the reason, and gives libgit2 a fixed text: `git2` panics on
    /// one with a NUL in it, and a server could send that.
    fn fail(&self, error: Error) -> io::Error {
        self.failure().get_or_insert(error);
        io::Error::other("the request failed")
    }
}

thread_local! {
    static SESSION: RefCell<Option<Arc<Session>>> = const { RefCell::new(None) };
}

/// Clears the session even if the operation panics.
struct Leave;

impl Drop for Leave {
    fn drop(&mut self) {
        SESSION.with_borrow_mut(|s| *s = None);
    }
}

/// Runs a libgit2 operation that may use the network.
pub(crate) fn online<T>(
    credential: Option<Credential>,
    transfer: Arc<Transfer>,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    register()?;
    let session = Arc::new(Session {
        credential,
        transfer,
        failure: Mutex::new(None),
    });
    SESSION.with_borrow_mut(|s| *s = Some(session.clone()));
    let leave = Leave;
    let result = work();
    drop(leave);
    result.map_err(|e| {
        if session.transfer.is_cancelled() {
            return Error::Cancelled;
        }
        session.failure().take().unwrap_or(e)
    })
}

/// Makes libgit2 use [`Http`] for web addresses. Only the first call counts.
fn register() -> Result<()> {
    static DONE: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    DONE.get_or_init(|| {
        for scheme in ["https", "http"] {
            // SAFETY: libgit2 keeps its transports in an unguarded list.
            // `OnceLock` lets one thread in here, and every operation that
            // reads the list goes through `online`, so it waits for this.
            unsafe { git2::transport::register(scheme, connect) }.map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .clone()
    .map_err(Error::Other)
}

fn connect<'r>(remote: &'r git2::Remote<'_>) -> std::result::Result<Transport<'r>, git2::Error> {
    let session = SESSION
        .with_borrow(Clone::clone)
        .ok_or_else(|| git2::Error::from_str("not an online operation"))?;
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // Some servers answer only to clients that call themselves git.
        .user_agent(concat!(
            "git/2.0 (mergewell/",
            env!("CARGO_PKG_VERSION"),
            ")"
        ))
        .timeout_resolve(Some(SILENCE))
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(SILENCE))
        .timeout_per_write(Some(SILENCE))
        // A renamed repository is somewhere else on the same host.
        .redirect_auth_headers(RedirectAuthHeaders::SameHost)
        .build()
        .into();
    let http = Http {
        agent,
        session,
        moved: Arc::default(),
    };
    Transport::smart(remote, true, http)
}

struct Http {
    agent: ureq::Agent,
    session: Arc<Session>,
    /// Where the first request was redirected to. The POST after it has to go
    /// there directly: a redirected POST arrives as a GET.
    moved: Arc<Mutex<Option<String>>>,
}

impl SmartSubtransport for Http {
    fn action(
        &self,
        url: &str,
        action: Service,
    ) -> std::result::Result<Box<dyn git2::transport::SmartSubtransportStream>, git2::Error> {
        let (service, post) = match action {
            Service::UploadPackLs => ("git-upload-pack", false),
            Service::UploadPack => ("git-upload-pack", true),
            Service::ReceivePackLs => ("git-receive-pack", false),
            Service::ReceivePack => ("git-receive-pack", true),
        };
        Ok(Box::new(Exchange {
            agent: self.agent.clone(),
            session: self.session.clone(),
            moved: self.moved.clone(),
            base: url.trim_end_matches('/').to_string(),
            service,
            post,
            body: Vec::new(),
            reply: None,
        }))
    }

    fn close(&self) -> std::result::Result<(), git2::Error> {
        Ok(())
    }
}

/// One request: libgit2 writes its body, then reads the answer.
struct Exchange {
    agent: ureq::Agent,
    session: Arc<Session>,
    moved: Arc<Mutex<Option<String>>>,
    base: String,
    service: &'static str,
    post: bool,
    body: Vec<u8>,
    reply: Option<Box<dyn Read + Send>>,
}

impl Exchange {
    fn send(&mut self) -> Result<Box<dyn Read + Send>> {
        let mut moved = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
        let base = moved.as_deref().unwrap_or(&self.base);
        let host = check_url(base)?.to_string();
        let auth = self
            .session
            .credential
            .as_ref()
            .filter(|c| c.host.eq_ignore_ascii_case(&host))
            .map(|c| {
                let pair = format!("{}:{}", c.username, c.token);
                let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
                format!("Basic {encoded}")
            });
        let service = self.service;
        let sent = if self.post {
            let mut request = self
                .agent
                .post(format!("{base}/{service}"))
                .header("Content-Type", format!("application/x-{service}-request"))
                .header("Accept", format!("application/x-{service}-result"));
            if let Some(auth) = &auth {
                request = request.header("Authorization", auth);
            }
            request.send(&self.body[..])
        } else {
            let mut request = self
                .agent
                .get(format!("{base}/info/refs?service={service}"));
            if let Some(auth) = &auth {
                request = request.header("Authorization", auth);
            }
            request.call()
        };
        let mut response = sent.map_err(|e| Error::Network {
            host: host.clone(),
            message: e.to_string(),
        })?;
        let status = response.status().as_u16();
        let kind = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if status != 200 {
            // GitHub explains a refused push in plain text.
            let said = if kind.starts_with("text/plain") {
                let limited = response.body_mut().with_config().limit(4096);
                limited.read_to_string().unwrap_or_default()
            } else {
                String::new()
            };
            return Err(refusal(status, host, auth.is_some(), &said));
        }
        if !kind.starts_with(&format!("application/x-{service}-")) {
            return Err(Error::Network {
                host,
                message: "that address isn't a Git repository".into(),
            });
        }
        if !self.post {
            let end = format!("/info/refs?service={service}");
            let landed = response.get_uri().to_string();
            if let Some(new) = landed.strip_suffix(&end)
                && new != base
            {
                check_url(new)?;
                *moved = Some(new.to_string());
            }
        }
        Ok(Box::new(response.into_body().into_reader()))
    }
}

fn refusal(status: u16, host: String, signed_in: bool, said: &str) -> Error {
    // One line, with nothing invisible in it.
    let said = mergewell_model::plain_line(said.lines().next().unwrap_or_default());
    match status {
        // Forges also say "not found" for what you may not see.
        401 | 403 | 404 => Error::Refused {
            host,
            signed_in,
            said: if said.is_empty() {
                String::new()
            } else {
                format!(" The server says: {said}")
            },
        },
        429 => Error::Network {
            host,
            message: "too many requests; try again later".into(),
        },
        _ => Error::Network {
            host,
            message: format!("HTTP {status} {said}").trim_end().to_string(),
        },
    }
}

impl Read for Exchange {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.session.transfer.is_cancelled() {
            return Err(self.session.fail(Error::Cancelled));
        }
        if self.reply.is_none() {
            let reply = self.send().map_err(|e| self.session.fail(e))?;
            self.reply = Some(reply);
        }
        let Some(reply) = &mut self.reply else {
            return Ok(0);
        };
        let n = reply.read(buf).map_err(|e| {
            self.session.fail(Error::Network {
                host: host_of(&self.base).unwrap_or_default().to_string(),
                message: e.to_string(),
            })
        })?;
        let bytes = &self.session.transfer.bytes;
        bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl Write for Exchange {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.body.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The host (and port) of a web address.
pub fn host_of(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    // Never a name and password somebody put in the address.
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    (!host.is_empty()).then_some(host)
}

/// The host, if it's an address Mergewell may connect to.
pub(crate) fn check_url(url: &str) -> Result<&str> {
    let host = host_of(url).unwrap_or_default();
    let secure = url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    let testing = cfg!(any(test, feature = "test-api")) && url.starts_with("http://127.0.0.1:");
    if host.is_empty() || !(secure || testing) {
        return Err(Error::NotHttps);
    }
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_addresses_are_used() {
        assert_eq!(
            check_url("https://github.com/o/r.git").unwrap(),
            "github.com"
        );
        assert_eq!(
            check_url("HTTPS://git.example.org:8443/r").unwrap(),
            "git.example.org:8443"
        );
        for bad in [
            "http://github.com/o/r",
            "git@github.com:o/r.git",
            "ssh://git@github.com/o/r",
            "/etc",
            "file:///etc",
            "https://",
            "http://127.0.0.1.evil.example/r",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_host_is_what_comes_after_any_password() {
        assert_eq!(
            host_of("https://github.com@evil.example/r"),
            Some("evil.example")
        );
        assert_eq!(
            host_of("https://evil.example/@github.com"),
            Some("evil.example")
        );
    }

    #[test]
    fn a_token_never_shows_in_debug_output() {
        let c = Credential {
            host: "h".into(),
            username: "u".into(),
            token: "hunter2".into(),
        };
        assert!(!format!("{c:?}").contains("hunter2"));
    }

    #[test]
    fn a_refusal_passes_on_what_the_server_said() {
        let e = refusal(
            403,
            "github.com".into(),
            true,
            "Permission denied to ann.\nmore",
        );
        assert!(e.to_string().ends_with("Permission denied to ann."), "{e}");
    }
}
