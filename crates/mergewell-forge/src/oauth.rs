//! Signing in through the browser with the OAuth 2.0 device flow
//! (RFC 8628): Mergewell shows a short code, the user approves it on the
//! forge's website, and Mergewell receives a token. Only public client IDs
//! are involved; there's no client secret to protect.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use ureq::Agent;

use crate::{ForgeError, ForgeKind};

/// A registered OAuth application on one forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OAuthApp {
    pub kind: ForgeKind,
    pub host: &'static str,
    pub client_id: &'static str,
    pub scopes: &'static str,
    device_code_url: &'static str,
    token_url: &'static str,
}

pub const GITHUB: OAuthApp = OAuthApp {
    kind: ForgeKind::GitHub,
    host: "github.com",
    client_id: "Ov23liC2VbE5I2ojGGFm",
    scopes: "repo read:user workflow",
    device_code_url: "https://github.com/login/device/code",
    token_url: "https://github.com/login/oauth/access_token",
};

pub const GITLAB: OAuthApp = OAuthApp {
    kind: ForgeKind::GitLab,
    host: "gitlab.com",
    client_id: "8e58597644c4e9ff2df9ab5fcd992b3e526337ba682deb5d911f012183f72b1a",
    scopes: "api read_user write_repository",
    device_code_url: "https://gitlab.com/oauth/authorize_device",
    token_url: "https://gitlab.com/oauth/token",
};

/// The OAuth app for a forge instance, if Mergewell has one registered.
pub fn app_for(kind: ForgeKind, host: &str) -> Option<&'static OAuthApp> {
    [&GITHUB, &GITLAB]
        .into_iter()
        .find(|a| a.kind == kind && a.host == host)
}

/// The code to show the user while they approve the sign-in.
#[derive(Clone)]
pub struct DeviceCode {
    pub app: &'static OAuthApp,
    /// What the user types on the website, e.g. `42FF-3EF1`.
    pub user_code: String,
    /// Where they type it.
    pub verification_uri: String,
    /// Same page with the code filled in, when the forge offers it.
    pub verification_uri_complete: Option<String>,
    device_code: String,
    interval: u64,
    expires_at: u64,
}

impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("host", &self.app.host)
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .finish_non_exhaustive()
    }
}

impl DeviceCode {
    /// The page to open: with the code pre-filled if possible.
    pub fn browser_url(&self) -> &str {
        self.verification_uri_complete
            .as_deref()
            .unwrap_or(&self.verification_uri)
    }

    /// How long the forge wants between polls.
    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval)
    }
}

/// Where a sign-in stands, from [`poll_token`].
#[derive(Debug)]
pub enum Poll {
    /// Not approved yet: ask again after the interval.
    Pending,
    /// Ask less often: 5 more seconds between polls from now on.
    SlowDown,
    Approved(OAuthToken),
    /// Declined, expired or refused: this code won't work any more.
    Over(ForgeError),
}

/// A token from the forge, with what's needed to renew it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthToken {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Unix time the access token stops working; `None` = doesn't expire.
    #[serde(default)]
    pub expires_at: Option<u64>,
}

impl OAuthToken {
    /// The form it's saved in (pass to [`crate::AccountStore::add`] for a
    /// browser sign-in).
    pub fn to_secret(&self) -> String {
        serde_json::to_string(self).expect("token serializes")
    }

    /// True if it expires within `margin` (or already has).
    pub fn expires_within(&self, margin: Duration) -> bool {
        self.expires_at
            .is_some_and(|at| now() + margin.as_secs() >= at)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn agent() -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("mergewell/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn error(app: &OAuthApp, message: impl Into<String>) -> ForgeError {
    ForgeError::Request {
        host: app.host.into(),
        message: message.into(),
    }
}

/// POSTs a form and returns the JSON reply, whatever the HTTP status
/// (OAuth servers report errors in the body).
fn post_form(
    app: &OAuthApp,
    url: &str,
    form: &[(&str, &str)],
) -> Result<serde_json::Value, ForgeError> {
    let mut resp = agent()
        .post(url)
        .header("Accept", "application/json")
        .send_form(form.iter().copied())
        .map_err(|e| error(app, e.to_string()))?;
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| error(app, e.to_string()))?;
    serde_json::from_str(&body).map_err(|_| {
        error(
            app,
            format!(
                "unexpected response: {}",
                body.chars().take(200).collect::<String>()
            ),
        )
    })
}

/// Step 1: get a code for the user to approve.
pub fn start_device_flow(app: &'static OAuthApp) -> Result<DeviceCode, ForgeError> {
    let v = post_form(
        app,
        app.device_code_url,
        &[("client_id", app.client_id), ("scope", app.scopes)],
    )?;
    if let Some(e) = v["error"].as_str() {
        let hint = if e == "access_denied" && app.kind == ForgeKind::GitLab {
            " (the Mergewell app on GitLab may be set to Confidential)"
        } else {
            ""
        };
        return Err(error(
            app,
            format!(
                "sign-in was refused: {}{hint}",
                v["error_description"].as_str().unwrap_or(e)
            ),
        ));
    }
    let field = |k: &str| v[k].as_str().map(str::to_string);
    let (Some(device_code), Some(user_code), Some(verification_uri)) = (
        field("device_code"),
        field("user_code"),
        field("verification_uri"),
    ) else {
        return Err(error(app, "unexpected response from the sign-in service"));
    };
    Ok(DeviceCode {
        app,
        user_code,
        verification_uri,
        verification_uri_complete: field("verification_uri_complete"),
        device_code,
        interval: v["interval"].as_u64().unwrap_or(5).max(1),
        expires_at: now() + v["expires_in"].as_u64().unwrap_or(900),
    })
}

/// Step 2: wait until the user approves (or declines, or the code
/// expires). Blocking; returns early with an error if `cancel` is set.
pub fn wait_for_token(
    code: &DeviceCode,
    cancel: &Arc<AtomicBool>,
) -> Result<OAuthToken, ForgeError> {
    let app = code.app;
    let mut interval = code.interval;
    loop {
        // Sleep in small steps so Cancel is quick.
        for _ in 0..interval * 4 {
            if cancel.load(Ordering::Relaxed) {
                return Err(error(app, "sign-in cancelled"));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        match poll_token(code)? {
            Poll::Pending => {}
            Poll::SlowDown => interval += 5,
            Poll::Approved(token) => return Ok(token),
            Poll::Over(e) => return Err(e),
        }
    }
}

/// Asks once whether the user has approved the code. An `Err` is only a
/// failed request, so asking again may work. For apps that can be suspended
/// while they wait; others can use [`wait_for_token`].
pub fn poll_token(code: &DeviceCode) -> Result<Poll, ForgeError> {
    let app = code.app;
    if now() >= code.expires_at {
        return Ok(Poll::Over(error(app, "the code expired; start again")));
    }
    let v = post_form(
        app,
        app.token_url,
        &[
            ("client_id", app.client_id),
            ("device_code", &code.device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ],
    )?;
    Ok(poll_reply(app, &v))
}

fn poll_reply(app: &OAuthApp, v: &serde_json::Value) -> Poll {
    match v["error"].as_str() {
        None => parse_token(app, v).map_or_else(Poll::Over, Poll::Approved),
        Some("authorization_pending") => Poll::Pending,
        Some("slow_down") => Poll::SlowDown,
        Some("expired_token") => Poll::Over(error(app, "the code expired; start again")),
        Some("access_denied") => Poll::Over(error(app, "sign-in was declined")),
        Some(other) => Poll::Over(error(app, v["error_description"].as_str().unwrap_or(other))),
    }
}

/// Renews an expiring token with its refresh token.
pub fn refresh(app: &'static OAuthApp, refresh_token: &str) -> Result<OAuthToken, ForgeError> {
    let v = post_form(
        app,
        app.token_url,
        &[
            ("client_id", app.client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ],
    )?;
    if v["error"].is_string() {
        return Err(error(
            app,
            "your sign-in expired; sign in again from Accounts".to_string(),
        ));
    }
    parse_token(app, &v)
}

fn parse_token(app: &OAuthApp, v: &serde_json::Value) -> Result<OAuthToken, ForgeError> {
    let access_token = v["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| error(app, "no token in the sign-in response"))?
        .to_string();
    Ok(OAuthToken {
        access_token,
        refresh_token: v["refresh_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_string),
        // 0 or missing means it doesn't expire (GitHub OAuth apps).
        expires_at: v["expires_in"]
            .as_u64()
            .filter(|s| *s > 0)
            .map(|s| now() + s),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tokens_with_and_without_expiry() {
        let gh = parse_token(
            &GITHUB,
            &serde_json::json!({"access_token": "gho_x", "token_type": "bearer", "scope": "repo"}),
        )
        .unwrap();
        assert_eq!(gh.expires_at, None);
        assert!(!gh.expires_within(Duration::from_secs(3600)));

        let gl = parse_token(
            &GITLAB,
            &serde_json::json!({"access_token": "a", "refresh_token": "r", "expires_in": 7200}),
        )
        .unwrap();
        assert_eq!(gl.refresh_token.as_deref(), Some("r"));
        assert!(!gl.expires_within(Duration::from_secs(300)));
        assert!(gl.expires_within(Duration::from_secs(7300)));

        assert!(parse_token(&GITHUB, &serde_json::json!({"error": "x"})).is_err());
    }

    #[test]
    fn reads_poll_replies() {
        let reply = |v| poll_reply(&GITHUB, &v);
        let error = |e: &str| serde_json::json!({ "error": e });
        assert!(matches!(
            reply(error("authorization_pending")),
            Poll::Pending
        ));
        assert!(matches!(reply(error("slow_down")), Poll::SlowDown));
        for over in ["expired_token", "access_denied", "anything_else"] {
            assert!(matches!(reply(error(over)), Poll::Over(_)), "{over}");
        }
        assert!(matches!(
            reply(serde_json::json!({ "access_token": "gho_x" })),
            Poll::Approved(t) if t.access_token == "gho_x"
        ));
    }

    #[test]
    fn finds_registered_apps() {
        assert_eq!(app_for(ForgeKind::GitHub, "github.com"), Some(&GITHUB));
        assert_eq!(app_for(ForgeKind::GitLab, "gitlab.com"), Some(&GITLAB));
        assert_eq!(app_for(ForgeKind::GitLab, "gitlab.example.org"), None);
        assert_eq!(app_for(ForgeKind::Forgejo, "codeberg.org"), None);
    }

    /// Asks GitHub for a real device code (harmless; it expires unused).
    #[test]
    #[ignore]
    fn github_issues_a_device_code() {
        let code = start_device_flow(&GITHUB).unwrap();
        assert_eq!(
            code.user_code.len(),
            9,
            "like 42FF-3EF1: {}",
            code.user_code
        );
        assert!(code.verification_uri.starts_with("https://github.com/"));
        assert!(!format!("{code:?}").contains(&code.device_code));
    }

    /// Asks GitLab for a real device code. Needs "Device authorization
    /// grant" ticked on the Mergewell app in GitLab's settings.
    #[test]
    #[ignore]
    fn gitlab_issues_a_device_code() {
        let code = start_device_flow(&GITLAB).unwrap();
        assert!(!code.user_code.is_empty());
        assert!(code.browser_url().contains("user_code="), "pre-filled link");
    }

    /// Polling before approval reports "pending", and cancel stops the wait.
    #[test]
    #[ignore]
    fn waiting_can_be_cancelled() {
        let code = start_device_flow(&GITHUB).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let t = std::thread::spawn(move || wait_for_token(&code, &c2));
        std::thread::sleep(Duration::from_secs(7)); // one poll: still pending
        cancel.store(true, Ordering::Relaxed);
        let err = t.join().unwrap().unwrap_err().to_string();
        assert!(err.contains("cancelled"), "{err}");
    }
}
