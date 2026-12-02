//! A small blocking HTTP client shared by the GitLab and Forgejo browsers:
//! auth header, timeouts, and mapping HTTP errors to [`ForgeError`].

use std::io::Read;
use std::time::Duration;

use ureq::Agent;
use ureq::http::{HeaderMap, Response};

use crate::{FileContent, ForgeError};

#[derive(Clone)]
pub(crate) struct Http {
    agent: Agent,
    host: String,
    auth: Option<(&'static str, String)>,
}

impl Http {
    pub fn new(host: &str, auth: Option<(&'static str, String)>) -> Self {
        let agent: Agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("mergewell/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            agent,
            host: host.to_string(),
            auth,
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn signed_in(&self) -> bool {
        self.auth.is_some()
    }

    pub fn error(&self, message: impl Into<String>) -> ForgeError {
        ForgeError::Request {
            host: self.host.clone(),
            message: message.into(),
        }
    }

    pub fn send(&self, url: &str) -> Result<Response<ureq::Body>, ForgeError> {
        let mut req = self.agent.get(url).header("Accept", "application/json");
        if let Some((name, value)) = &self.auth {
            req = req.header(*name, value);
        }
        let resp = req.call().map_err(|e| self.error(e.to_string()))?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(resp);
        }
        Err(match status {
            401 if self.signed_in() => {
                self.error("your token was rejected; it may have expired (re-add the account)")
            }
            401 | 403 if !self.signed_in() => ForgeError::NotFound {
                host: self.host.clone(),
                signed_in: false,
            },
            403 => self.error("your token doesn't have access to this"),
            404 => ForgeError::NotFound {
                host: self.host.clone(),
                signed_in: self.signed_in(),
            },
            429 => ForgeError::RateLimited {
                host: self.host.clone(),
                signed_in: self.signed_in(),
            },
            409 => self.error("the repository is empty"),
            other => self.error(format!("HTTP {other}")),
        })
    }

    /// POSTs a JSON body and reads a JSON reply (creating things).
    pub fn post_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<T, ForgeError> {
        let value = self.send_json("POST", url, body)?;
        serde_json::from_value(value).map_err(|e| self.error(format!("unexpected response: {e}")))
    }

    /// Sends a JSON body with POST, PUT or PATCH. Returns the reply as JSON
    /// (`null` for an empty reply); refusals carry the forge's explanation.
    pub fn send_json(
        &self,
        method: &str,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ForgeError> {
        let mut req = match method {
            "PUT" => self.agent.put(url),
            "PATCH" => self.agent.patch(url),
            _ => self.agent.post(url),
        }
        .header("Accept", "application/json");
        if let Some((name, value)) = &self.auth {
            req = req.header(*name, value);
        }
        let mut resp = req.send_json(body).map_err(|e| self.error(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(self.error(format!("HTTP {status}: {}", api_message(&text))));
        }
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| self.error(format!("unexpected response: {e}")))
    }

    pub fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, ForgeError> {
        Ok(self.get_json_with_headers(url)?.0)
    }

    /// JSON plus response headers (for pagination headers).
    pub fn get_json_with_headers<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<(T, HeaderMap), ForgeError> {
        let mut resp = self.send(url)?;
        let headers = resp.headers().clone();
        let value = resp
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_json()
            .map_err(|e| self.error(format!("unexpected response: {e}")))?;
        Ok((value, headers))
    }

    /// A text response (diffs), up to `max` bytes.
    pub fn get_text(&self, url: &str, max: u64) -> Result<String, ForgeError> {
        let mut resp = self.send(url)?;
        let mut bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(max)
            .read_to_end(&mut bytes)
            .map_err(|e| self.error(e.to_string()))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A file's contents for preview, classified as text, binary or too large.
    pub fn get_file(&self, url: &str, max: u64) -> Result<FileContent, ForgeError> {
        let mut resp = self.send(url)?;
        let mut bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| self.error(e.to_string()))?;
        Ok(FileContent::from_bytes(bytes, max))
    }
}

/// The human-readable part of a forge's JSON error body, else the raw text.
pub(crate) fn api_message(body: &str) -> String {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return body.chars().take(300).collect(),
    };
    let mut parts = Vec::new();
    for key in ["message", "error", "error_description"] {
        flatten_message(&v[key], None, &mut parts);
    }
    // GitHub puts details in errors[].message, or errors[] as plain text.
    if let Some(errors) = v["errors"].as_array() {
        parts.extend(
            errors
                .iter()
                .filter_map(|e| e["message"].as_str().or(e.as_str()).map(str::to_string)),
        );
    }
    if parts.is_empty() {
        body.chars().take(300).collect()
    } else {
        parts.join("; ")
    }
}

/// Collects readable text from a message that may be a string, a list, or
/// (GitLab) an object of field -> list of problems, e.g.
/// `{"target_branch": ["does not exist"]}` -> "target branch does not exist".
fn flatten_message(v: &serde_json::Value, field: Option<&str>, out: &mut Vec<String>) {
    let label = |s: &str| match field {
        Some(f) => format!("{} {s}", f.replace('_', " ")),
        None => s.to_string(),
    };
    match v {
        serde_json::Value::String(s) => out.push(label(s)),
        serde_json::Value::Array(items) => {
            for item in items {
                flatten_message(item, field, out);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, item) in map {
                flatten_message(item, Some(k), out);
            }
        }
        _ => {}
    }
}

/// Percent-encodes a whole string, slashes included (GitLab project ids
/// and file paths).
pub(crate) fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn extracts_api_error_messages() {
        assert_eq!(
            super::api_message(
                r#"{"message":"Validation Failed","errors":[{"message":"A pull request already exists"}]}"#
            ),
            "Validation Failed; A pull request already exists"
        );
        assert_eq!(
            super::api_message(r#"{"message":["Another open merge request already exists"]}"#),
            "Another open merge request already exists"
        );
        assert_eq!(super::api_message("plain text"), "plain text");
        assert_eq!(
            super::api_message(r#"{"message":{"target_branch":["does not exist"]}}"#),
            "target branch does not exist"
        );
    }

    #[test]
    fn encodes_components() {
        assert_eq!(
            super::encode_component("group/sub/proj"),
            "group%2Fsub%2Fproj"
        );
        assert_eq!(super::encode_component("a b.md"), "a%20b.md");
    }
}
