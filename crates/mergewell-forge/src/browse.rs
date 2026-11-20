//! Forge-neutral types for browsing a repository without cloning it.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    pub full_name: String,
    pub description: Option<String>,
    pub default_branch: String,
    pub stars: u64,
    pub private: bool,
    pub web_url: String,
}

/// A repository you can access with a signed-in account, as listed by
/// [`ForgeClient::my_repositories`](crate::ForgeClient::my_repositories).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRepo {
    /// `owner/name`, or `group/subgroup/name` on GitLab.
    pub full_name: String,
    pub description: Option<String>,
    pub private: bool,
    /// The HTTPS clone URL.
    pub clone_url: String,
    pub web_url: String,
    /// When it last changed, as the forge reports it (RFC 3339), for sorting.
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSummary {
    pub sha: String,
    /// First line of the message.
    pub summary: String,
    /// Forge username if linked, otherwise the Git author name.
    pub author: String,
    /// `YYYY-MM-DD`.
    pub date: String,
}

/// An open pull request (merge request on GitLab).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    /// `#123` on GitHub/Forgejo, `!123` (iid) on GitLab.
    pub number: u64,
    pub title: String,
    pub author: String,
    /// Branch the changes come from.
    pub source_branch: String,
    /// Branch they'd be merged into.
    pub target_branch: String,
    /// The source branch lives in a fork.
    pub from_fork: bool,
    pub draft: bool,
    /// `YYYY-MM-DD`.
    pub updated: String,
    pub web_url: String,
    /// Description, as written (Markdown).
    pub body: String,
    /// GitHub's GraphQL node id (needed to mark a draft ready); empty elsewhere.
    pub api_id: String,
}

/// How a pull request's commits land on the target branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MergeMethod {
    /// A merge commit.
    Merge,
    /// One commit with all the changes.
    Squash,
    /// The commits replayed on top, no merge commit.
    Rebase,
}

impl std::fmt::Display for MergeMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MergeMethod::Merge => "Merge commit",
            MergeMethod::Squash => "Squash and merge",
            MergeMethod::Rebase => "Rebase and merge",
        })
    }
}

/// The title without a draft marker ("Draft:", "WIP:", "[WIP]", ...).
pub fn strip_draft_prefix(title: &str) -> String {
    let mut t = title.trim();
    loop {
        let lower = t.to_ascii_lowercase();
        let Some(prefix) = ["draft:", "[draft]", "(draft)", "wip:", "[wip]"]
            .into_iter()
            .find(|p| lower.starts_with(p))
        else {
            return t.to_string();
        };
        t = t[prefix.len()..].trim_start();
    }
}

/// What's needed to open a pull request from a branch in the same repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    pub title: String,
    pub body: String,
    pub source_branch: String,
    pub target_branch: String,
    pub draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    // Order matters: folders sort before files.
    Dir,
    Submodule,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// Full path from the repo root, `/`-separated.
    pub path: String,
    pub kind: EntryKind,
    /// Size in bytes, for files.
    pub size: Option<u64>,
}

impl TreeEntry {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    fn parent(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(parent, _)| parent)
    }
}

/// A whole repository tree at one commit.
#[derive(Debug, Clone, Default)]
pub struct Tree {
    entries: Vec<TreeEntry>,
    /// The forge cut the listing short (very large repos).
    pub truncated: bool,
}

impl Tree {
    pub fn new(entries: Vec<TreeEntry>, truncated: bool) -> Self {
        Self { entries, truncated }
    }

    /// Builds a tree from a flat list of file paths (with sizes), adding the
    /// folders they live in. Used for repositories on disk.
    pub fn from_files(files: impl IntoIterator<Item = (String, Option<u64>)>) -> Self {
        let mut dirs = std::collections::BTreeSet::new();
        let mut entries = Vec::new();
        for (path, size) in files {
            let mut parent = path.as_str();
            while let Some((p, _)) = parent.rsplit_once('/') {
                if !dirs.insert(p.to_string()) {
                    break; // this folder and its parents are already known
                }
                parent = p;
            }
            entries.push(TreeEntry {
                path,
                kind: EntryKind::File,
                size,
            });
        }
        entries.extend(dirs.into_iter().map(|path| TreeEntry {
            path,
            kind: EntryKind::Dir,
            size: None,
        }));
        Self::new(entries, false)
    }

    pub fn entries(&self) -> &[TreeEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Direct children of `dir` (`""` for the root): folders first, then by name.
    pub fn children(&self, dir: &str) -> Vec<&TreeEntry> {
        let dir = dir.trim_matches('/');
        let mut children: Vec<_> = self.entries.iter().filter(|e| e.parent() == dir).collect();
        children.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.name().to_lowercase().cmp(&b.name().to_lowercase()))
        });
        children
    }

    pub fn get(&self, path: &str) -> Option<&TreeEntry> {
        self.entries.iter().find(|e| e.path == path)
    }

    /// The README at the root, preferring Markdown.
    pub fn readme(&self) -> Option<&TreeEntry> {
        let candidates: Vec<_> = self
            .children("")
            .into_iter()
            .filter(|e| e.kind == EntryKind::File && e.name().to_lowercase().starts_with("readme"))
            .collect();
        candidates
            .iter()
            .find(|e| e.name().to_lowercase().ends_with(".md"))
            .or(candidates.first())
            .copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    Text(String),
    Binary,
    TooLarge(u64),
}

impl FileContent {
    /// Classifies downloaded bytes: binary if it has NUL bytes or isn't UTF-8.
    pub fn from_bytes(bytes: Vec<u8>, max: u64) -> Self {
        if bytes.len() as u64 > max {
            return Self::TooLarge(bytes.len() as u64);
        }
        if bytes.contains(&0) {
            return Self::Binary;
        }
        match String::from_utf8(bytes) {
            Ok(text) => Self::Text(text),
            Err(_) => Self::Binary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: EntryKind) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            kind,
            size: (kind == EntryKind::File).then_some(10),
        }
    }

    fn sample() -> Tree {
        Tree::new(
            vec![
                entry("src", EntryKind::Dir),
                entry("src/main.rs", EntryKind::File),
                entry("src/util", EntryKind::Dir),
                entry("src/util/mod.rs", EntryKind::File),
                entry("README.md", EntryKind::File),
                entry("Cargo.toml", EntryKind::File),
                entry("docs", EntryKind::Dir),
                entry("vendor", EntryKind::Submodule),
            ],
            false,
        )
    }

    #[test]
    fn strips_draft_prefixes() {
        assert_eq!(strip_draft_prefix("Draft: Add notes"), "Add notes");
        assert_eq!(strip_draft_prefix("WIP: [Draft] fix"), "fix");
        assert_eq!(strip_draft_prefix("[WIP]  tidy"), "tidy");
        assert_eq!(strip_draft_prefix("Drafting tools"), "Drafting tools");
        assert_eq!(strip_draft_prefix("  plain  "), "plain");
    }

    #[test]
    fn lists_children_folders_first() {
        let tree = sample();
        let root: Vec<_> = tree.children("").iter().map(|e| e.name()).collect();
        assert_eq!(root, ["docs", "src", "vendor", "Cargo.toml", "README.md"]);
        let src: Vec<_> = tree.children("src").iter().map(|e| e.name()).collect();
        assert_eq!(src, ["util", "main.rs"]);
        assert_eq!(tree.children("src/util/").len(), 1);
    }

    #[test]
    fn builds_tree_from_files() {
        let tree = Tree::from_files([
            ("a/b/c.txt".to_string(), Some(1)),
            ("a/d.txt".to_string(), Some(2)),
            ("top.md".to_string(), None),
        ]);
        let root: Vec<_> = tree
            .children("")
            .iter()
            .map(|e| (e.name(), e.kind))
            .collect();
        assert_eq!(root, [("a", EntryKind::Dir), ("top.md", EntryKind::File)]);
        let a: Vec<_> = tree.children("a").iter().map(|e| e.name()).collect();
        assert_eq!(a, ["b", "d.txt"]);
        assert_eq!(tree.children("a/b").len(), 1);
        assert_eq!(tree.len(), 5);
    }

    #[test]
    fn finds_readme() {
        assert_eq!(sample().readme().unwrap().path, "README.md");
        assert!(Tree::default().readme().is_none());
    }

    #[test]
    fn classifies_file_content() {
        assert_eq!(
            FileContent::from_bytes(b"hi".to_vec(), 10),
            FileContent::Text("hi".into())
        );
        assert_eq!(
            FileContent::from_bytes(vec![0, 1, 2], 10),
            FileContent::Binary
        );
        assert_eq!(
            FileContent::from_bytes(vec![0xff, 0xfe], 10),
            FileContent::Binary
        );
        assert_eq!(
            FileContent::from_bytes(vec![b'a'; 11], 10),
            FileContent::TooLarge(11)
        );
    }
}
