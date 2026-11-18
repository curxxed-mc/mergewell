//! HTTPS credentials for the Git commands Mergewell runs.
//!
//! For each host with a signed-in account, Git gets a host-scoped
//! credential helper that answers with that account's username and token.
//! The token reaches the helper through an environment variable, never the
//! command line (other processes can read command lines). Helpers for
//! other hosts, and Git outside Mergewell, are untouched.

use std::process::Command;
use std::sync::RwLock;

/// A username and token Git may use for `https://<host>/...`.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpsCredential {
    pub host: String,
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for HttpsCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsCredential")
            .field("host", &self.host)
            .field("username", &self.username)
            .field("token", &"***")
            .finish()
    }
}

static CREDENTIALS: RwLock<Vec<HttpsCredential>> = RwLock::new(Vec::new());

/// Sets the credentials every later Git command uses (replacing earlier
/// ones). Call again whenever accounts change.
pub fn set_https_credentials(credentials: Vec<HttpsCredential>) {
    *CREDENTIALS.write().expect("credentials lock") = credentials;
}

/// Adds the credential configuration to a `git` command. Must run before
/// the subcommand is added (the `-c` options go first).
pub(crate) fn apply(cmd: &mut Command) {
    let creds = CREDENTIALS.read().expect("credentials lock");
    let (args, envs) = credential_config(&creds);
    cmd.args(args);
    cmd.envs(envs);
}

/// The `-c` options and environment for a set of credentials.
fn credential_config(creds: &[HttpsCredential]) -> (Vec<String>, Vec<(String, String)>) {
    let mut args = Vec::new();
    let mut envs = Vec::new();
    for (i, c) in creds.iter().enumerate() {
        // Only sane host names: the host ends up inside a config key.
        if c.host.is_empty()
            || !c
                .host
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | ':'))
        {
            continue;
        }
        let key = format!("credential.https://{}.helper", c.host);
        // An empty helper resets the list for this host (dropping e.g. a
        // stale store), then ours answers. Other hosts keep their helpers.
        args.push("-c".into());
        args.push(format!("{key}="));
        args.push("-c".into());
        args.push(format!(
            "{key}=!f() {{ test \"$1\" = get && printf 'username=%s\\npassword=%s\\n' \"$MERGEWELL_GIT_USER_{i}\" \"$MERGEWELL_GIT_TOKEN_{i}\"; }}; f"
        ));
        envs.push((format!("MERGEWELL_GIT_USER_{i}"), c.username.clone()));
        envs.push((format!("MERGEWELL_GIT_TOKEN_{i}"), c.token.clone()));
    }
    (args, envs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::Stdio;

    /// Asks Git, configured like Mergewell's commands, for credentials.
    fn fill(creds: &[HttpsCredential], host: &str) -> Option<(String, String)> {
        let (args, envs) = credential_config(creds);
        let mut child = Command::new("git")
            .args(&args)
            .args(["credential", "fill"])
            // Isolate from the user's own helpers and prompts.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .envs(envs)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("protocol=https\nhost={host}\n\n").as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8(out.stdout).unwrap();
        let get = |k: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .map(str::to_string)
        };
        Some((get("username")?, get("password")?))
    }

    fn cred(host: &str, user: &str, token: &str) -> HttpsCredential {
        HttpsCredential {
            host: host.into(),
            username: user.into(),
            token: token.into(),
        }
    }

    #[test]
    fn git_gets_the_right_token_per_host() {
        let creds = [
            cred("codeberg.org", "berg", "tok-codeberg"),
            cred("gitlab.com", "lab", "tok gitlab $HOME 'q'"),
        ];
        assert_eq!(
            fill(&creds, "codeberg.org"),
            Some(("berg".into(), "tok-codeberg".into()))
        );
        // Tokens with spaces, $ and quotes pass through untouched.
        assert_eq!(
            fill(&creds, "gitlab.com"),
            Some(("lab".into(), "tok gitlab $HOME 'q'".into()))
        );
        // Hosts without an account get nothing from us.
        assert_eq!(fill(&creds, "example.com"), None);
    }

    #[test]
    fn tokens_stay_out_of_arguments_and_bad_hosts_are_skipped() {
        let creds = [
            cred("codeberg.org", "berg", "secret-token"),
            cred("evil.com\" ; rm -rf ~ #", "x", "y"),
        ];
        let (args, envs) = credential_config(&creds);
        assert!(args.iter().all(|a| !a.contains("secret-token")));
        assert!(envs.iter().any(|(_, v)| v == "secret-token"));
        assert_eq!(args.len(), 4, "only the valid host is configured");
        assert!(format!("{:?}", creds[0]).contains("***"));
    }
}
