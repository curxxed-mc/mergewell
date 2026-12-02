//! Working out which forge a Git remote URL points to.

use crate::ForgeKind;

/// A repository on a forge, identified from a remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub kind: ForgeKind,
    pub host: String,
    /// Owner, or the full group path on GitLab (`group/subgroup`).
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    pub fn web_url(&self) -> String {
        format!("https://{}/{}", self.host, self.full_name())
    }

    /// A commit's page.
    pub fn commit_url(&self, sha: &str) -> String {
        let dash = match self.kind {
            ForgeKind::GitLab => "/-",
            _ => "",
        };
        format!("{}{dash}/commit/{sha}", self.web_url())
    }
}

/// Identifies the forge and repository from a remote URL.
///
/// Handles `https://host/owner/repo(.git)`, `ssh://git@host[:port]/owner/repo.git`
/// and scp-style `git@host:owner/repo.git`. Returns `None` for hosts that
/// aren't recognised; self-hosted instances on custom domains will be
/// configured explicitly by the user later.
pub fn detect(remote_url: &str) -> Option<RepoRef> {
    detect_with(remote_url, |_| None)
}

/// Like [`detect`], but `known_host` can say what kind of forge an
/// otherwise unrecognised host is (e.g. a self-hosted GitLab on a custom
/// domain the user has an account on). Well-known hosts win.
pub fn detect_with(
    remote_url: &str,
    known_host: impl Fn(&str) -> Option<ForgeKind>,
) -> Option<RepoRef> {
    let (host, path) = split_host_and_path(remote_url.trim())?;
    let kind = kind_for_host(&host).or_else(|| known_host(&host))?;

    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.rsplit_once('/')?;
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    // They go into API and web addresses: nothing that would change what
    // those point at.
    let safe = |part: &str| {
        !matches!(part, "" | "." | "..")
            && !part
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#' | '%' | '\\'))
    };
    if !owner.split('/').all(safe) || !safe(name) {
        return None;
    }
    // Only GitLab supports nested groups.
    if kind != ForgeKind::GitLab && owner.contains('/') {
        return None;
    }

    Some(RepoRef {
        kind,
        host,
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

fn split_host_and_path(url: &str) -> Option<(String, &str)> {
    if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "https" | "http" | "ssh" | "git") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?; // drop user@
        let host = host.split(':').next()?; // drop :port
        return Some((host.to_ascii_lowercase(), path));
    }

    // scp-style: [user@]host:path
    let (authority, path) = url.split_once(':')?;
    if authority.contains('/') {
        return None; // a local path, not a remote
    }
    let host = authority.rsplit('@').next()?;
    Some((host.to_ascii_lowercase(), path))
}

fn kind_for_host(host: &str) -> Option<ForgeKind> {
    match host {
        "github.com" => Some(ForgeKind::GitHub),
        "gitlab.com" => Some(ForgeKind::GitLab),
        "codeberg.org" | "gitea.com" => Some(ForgeKind::Forgejo),
        h if h.contains("gitlab") => Some(ForgeKind::GitLab),
        h if h.contains("forgejo") || h.contains("gitea") => Some(ForgeKind::Forgejo),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(url: &str, kind: ForgeKind, host: &str, owner: &str, name: &str) {
        let r = detect(url).unwrap_or_else(|| panic!("failed to detect {url}"));
        assert_eq!(
            (r.kind, r.host.as_str(), r.owner.as_str(), r.name.as_str()),
            (kind, host, owner, name)
        );
    }

    #[test]
    fn names_that_would_change_an_address_arent_recognised() {
        for bad in [
            "o/r?x", "o/r#x", "../r", "o/..", "o%2f/r", "a b/r", "o\\x/r",
        ] {
            assert_eq!(
                super::detect(&format!("https://github.com/{bad}")),
                None,
                "{bad}"
            );
        }
        assert!(super::detect("https://github.com/o.x-y/r_1.js").is_some());
    }

    #[test]
    fn commit_pages() {
        let url = |u: &str| super::detect(u).unwrap().commit_url("abc");
        assert_eq!(
            url("https://github.com/o/r"),
            "https://github.com/o/r/commit/abc"
        );
        assert_eq!(
            url("git@codeberg.org:o/r.git"),
            "https://codeberg.org/o/r/commit/abc"
        );
        assert_eq!(
            url("https://gitlab.com/g/s/r"),
            "https://gitlab.com/g/s/r/-/commit/abc"
        );
    }

    #[test]
    fn github_urls() {
        check(
            "https://github.com/curxxed-mc/mergewell.git",
            ForgeKind::GitHub,
            "github.com",
            "curxxed-mc",
            "mergewell",
        );
        check(
            "https://github.com/curxxed-mc/mergewell",
            ForgeKind::GitHub,
            "github.com",
            "curxxed-mc",
            "mergewell",
        );
        check(
            "git@github.com:curxxed-mc/mergewell.git",
            ForgeKind::GitHub,
            "github.com",
            "curxxed-mc",
            "mergewell",
        );
        check(
            "ssh://git@github.com/curxxed-mc/mergewell.git",
            ForgeKind::GitHub,
            "github.com",
            "curxxed-mc",
            "mergewell",
        );
    }

    #[test]
    fn gitlab_nested_groups() {
        check(
            "https://gitlab.com/group/sub/project.git",
            ForgeKind::GitLab,
            "gitlab.com",
            "group/sub",
            "project",
        );
        check(
            "git@gitlab.example.org:team/app.git",
            ForgeKind::GitLab,
            "gitlab.example.org",
            "team",
            "app",
        );
    }

    #[test]
    fn codeberg_and_forgejo() {
        check(
            "https://codeberg.org/someone/thing.git",
            ForgeKind::Forgejo,
            "codeberg.org",
            "someone",
            "thing",
        );
        check(
            "ssh://git@forgejo.example.net:2222/me/repo.git",
            ForgeKind::Forgejo,
            "forgejo.example.net",
            "me",
            "repo",
        );
    }

    #[test]
    fn rejects_unknown_and_local() {
        assert_eq!(detect("https://example.com/a/b.git"), None);
        assert_eq!(detect("/home/me/repos/thing"), None);
        assert_eq!(detect("https://github.com/a/b/c"), None);
    }

    #[test]
    fn custom_domains_via_known_hosts() {
        let known = |h: &str| (h == "framagit.org").then_some(ForgeKind::GitLab);
        let r = detect_with("https://framagit.org/group/sub/app.git", known).unwrap();
        assert_eq!(
            (r.kind, r.owner.as_str(), r.name.as_str()),
            (ForgeKind::GitLab, "group/sub", "app")
        );
        assert_eq!(detect("https://framagit.org/group/app"), None);
        // Well-known hosts aren't overridden.
        let wrong = |_: &str| Some(ForgeKind::GitLab);
        assert_eq!(
            detect_with("https://github.com/a/b", wrong).unwrap().kind,
            ForgeKind::GitHub
        );
    }

    #[test]
    fn web_url() {
        let r = detect("git@codeberg.org:me/repo.git").unwrap();
        assert_eq!(r.web_url(), "https://codeberg.org/me/repo");
    }
}
