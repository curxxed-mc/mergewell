//! Parsing of `git status --porcelain=v1 -z`.

/// What happened to a file on one side (staged or unstaged).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
}

impl ChangeKind {
    fn from_code(code: char) -> Option<Self> {
        Some(match code {
            'A' => Self::Added,
            'M' => Self::Modified,
            'D' => Self::Deleted,
            'R' => Self::Renamed,
            'C' => Self::Copied,
            'T' => Self::TypeChanged,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::Renamed => "renamed",
            Self::Copied => "copied",
            Self::TypeChanged => "type changed",
            Self::Untracked => "new",
            Self::Conflicted => "conflict",
        }
    }
}

/// One entry in the working-tree status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// The previous path, for renames and copies.
    pub original_path: Option<String>,
    /// Change recorded in the index (staged).
    pub staged: Option<ChangeKind>,
    /// Change in the working tree that isn't staged yet.
    pub unstaged: Option<ChangeKind>,
}

impl FileChange {
    /// The most relevant kind to show in a single-column list.
    pub fn display_kind(&self) -> ChangeKind {
        self.unstaged
            .or(self.staged)
            .unwrap_or(ChangeKind::Modified)
    }
}

/// Parses NUL-separated `git status --porcelain=v1 -z` output.
pub fn parse_porcelain_v1(output: &str) -> Vec<FileChange> {
    let mut entries = output.split('\0').filter(|s| !s.is_empty());
    let mut changes = Vec::new();

    while let Some(entry) = entries.next() {
        let mut chars = entry.chars();
        let (Some(x), Some(y)) = (chars.next(), chars.next()) else {
            continue;
        };
        let Some(path) = entry.get(3..) else { continue };

        let (staged, unstaged) = match (x, y) {
            ('?', '?') => (None, Some(ChangeKind::Untracked)),
            ('!', '!') => continue, // ignored files
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => {
                (Some(ChangeKind::Conflicted), Some(ChangeKind::Conflicted))
            }
            (x, y) => (ChangeKind::from_code(x), ChangeKind::from_code(y)),
        };

        // With -z, renames and copies are followed by the original path as its own field.
        let original_path = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            entries.next().map(str::to_string)
        } else {
            None
        };

        changes.push(FileChange {
            path: path.to_string(),
            original_path,
            staged,
            unstaged,
        });
    }

    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_states() {
        let out = " M src/lib.rs\0A  new.rs\0?? notes.txt\0MM both.rs\0 D gone.rs\0";
        let changes = parse_porcelain_v1(out);
        assert_eq!(changes.len(), 5);
        assert_eq!(changes[0].path, "src/lib.rs");
        assert_eq!(changes[0].staged, None);
        assert_eq!(changes[0].unstaged, Some(ChangeKind::Modified));
        assert_eq!(changes[1].staged, Some(ChangeKind::Added));
        assert_eq!(changes[2].display_kind(), ChangeKind::Untracked);
        assert_eq!(changes[3].staged, Some(ChangeKind::Modified));
        assert_eq!(changes[3].unstaged, Some(ChangeKind::Modified));
        assert_eq!(changes[4].unstaged, Some(ChangeKind::Deleted));
    }

    #[test]
    fn parses_renames_with_original_path() {
        let out = "R  new name.rs\0old name.rs\0 M after.rs\0";
        let changes = parse_porcelain_v1(out);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].path, "new name.rs");
        assert_eq!(changes[0].original_path.as_deref(), Some("old name.rs"));
        assert_eq!(changes[0].staged, Some(ChangeKind::Renamed));
        assert_eq!(changes[1].path, "after.rs");
    }

    #[test]
    fn parses_conflicts() {
        let changes = parse_porcelain_v1("UU merge.rs\0AA both-added.rs\0");
        assert!(
            changes
                .iter()
                .all(|c| c.display_kind() == ChangeKind::Conflicted)
        );
    }

    #[test]
    fn empty_output_means_clean() {
        assert!(parse_porcelain_v1("").is_empty());
    }
}
