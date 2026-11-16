//! Commit details and unified diffs, shared by local Git and forge APIs.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

impl DiffStatus {
    /// One-letter code as used by `git status`.
    pub fn letter(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Deleted => 'D',
            Self::Renamed => 'R',
            Self::Copied => 'C',
        }
    }
}

/// One file changed by a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    /// Previous path for renames and copies.
    pub old_path: Option<String>,
    pub status: DiffStatus,
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
    /// Hunks, starting at the first `@@` line. `None` when there's no
    /// textual diff (binary, pure rename, or the forge left it out).
    pub patch: Option<String>,
    /// The forge left this diff out for being too large.
    pub too_large: bool,
}

impl FileDiff {
    pub fn lines(&self) -> Vec<DiffLine> {
        self.patch
            .as_deref()
            .map(parse_patch_lines)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub sha: String,
    /// Full message: summary line, blank line, body.
    pub message: String,
    pub author: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub parents: Vec<String>,
    pub files: Vec<FileDiff>,
    /// The file list was cut short (forges cap very large commits).
    pub truncated: bool,
}

impl CommitDetail {
    pub fn summary(&self) -> &str {
        self.message.lines().next().unwrap_or_default()
    }

    /// The message after the summary line, trimmed.
    pub fn body(&self) -> &str {
        self.message
            .split_once('\n')
            .map_or("", |(_, rest)| rest)
            .trim()
    }

    pub fn total_additions(&self) -> usize {
        self.files.iter().map(|f| f.additions).sum()
    }

    pub fn total_deletions(&self) -> usize {
        self.files.iter().map(|f| f.deletions).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// `@@ -a,b +c,d @@` header.
    Hunk,
    Context,
    Added,
    Removed,
    /// `\ No newline at end of file`.
    NoNewline,
}

/// A displayable diff line with old/new line numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// Line content without the leading `+`/`-`/space.
    pub text: String,
}

/// Turns hunk text into lines with line numbers.
pub fn parse_patch_lines(patch: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    for raw in patch.lines() {
        let (kind, text) = if raw.starts_with("@@") {
            if let Some((o, n)) = parse_hunk_header(raw) {
                old = o;
                new = n;
            }
            lines.push(DiffLine {
                kind: LineKind::Hunk,
                old: None,
                new: None,
                text: raw.to_string(),
            });
            continue;
        } else if let Some(t) = raw.strip_prefix('+') {
            (LineKind::Added, t)
        } else if let Some(t) = raw.strip_prefix('-') {
            (LineKind::Removed, t)
        } else if raw.starts_with('\\') {
            (LineKind::NoNewline, raw)
        } else {
            (LineKind::Context, raw.strip_prefix(' ').unwrap_or(raw))
        };
        let (o, n) = match kind {
            LineKind::Added => (None, Some(new)),
            LineKind::Removed => (Some(old), None),
            LineKind::Context => (Some(old), Some(new)),
            _ => (None, None),
        };
        match kind {
            LineKind::Added => new += 1,
            LineKind::Removed => old += 1,
            LineKind::Context => {
                old += 1;
                new += 1;
            }
            _ => {}
        }
        lines.push(DiffLine {
            kind,
            old: o,
            new: n,
            text: text.to_string(),
        });
    }
    lines
}

/// `@@ -12,5 +14,7 @@ fn x()` → (12, 14).
fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.split_whitespace().skip(1);
    let start = |s: &str| s.get(1..)?.split(',').next()?.parse().ok();
    let old = start(parts.next()?)?;
    let new = start(parts.next()?)?;
    Some((old, new))
}

/// Splits `git show`/`git diff` output into per-file diffs.
pub fn parse_git_diff(output: &str) -> Vec<FileDiff> {
    let mut files = Vec::new();
    let mut current: Option<FileDiff> = None;
    let mut in_hunks = false;

    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.extend(current.take());
            in_hunks = false;
            // "a/old b/new"; refined below by ---/+++ and rename lines.
            let path = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b).to_string();
            current = Some(FileDiff {
                path,
                old_path: None,
                status: DiffStatus::Modified,
                additions: 0,
                deletions: 0,
                binary: false,
                patch: None,
                too_large: false,
            });
            continue;
        }
        let Some(file) = current.as_mut() else {
            continue;
        };

        if in_hunks || line.starts_with("@@") {
            in_hunks = true;
            match line.as_bytes().first() {
                Some(b'+') => file.additions += 1,
                Some(b'-') => file.deletions += 1,
                _ => {}
            }
            let patch = file.patch.get_or_insert_with(String::new);
            patch.push_str(line);
            patch.push('\n');
            continue;
        }

        if line.starts_with("new file mode") {
            file.status = DiffStatus::Added;
        } else if line.starts_with("deleted file mode") {
            file.status = DiffStatus::Deleted;
        } else if let Some(from) = line.strip_prefix("rename from ") {
            file.status = DiffStatus::Renamed;
            file.old_path = Some(from.to_string());
        } else if let Some(to) = line.strip_prefix("rename to ") {
            file.path = to.to_string();
        } else if let Some(from) = line.strip_prefix("copy from ") {
            file.status = DiffStatus::Copied;
            file.old_path = Some(from.to_string());
        } else if let Some(to) = line.strip_prefix("copy to ") {
            file.path = to.to_string();
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.binary = true;
        } else if let Some(p) = line.strip_prefix("+++ b/") {
            file.path = p.to_string();
        } else if let Some(p) = line.strip_prefix("--- a/")
            && file.status == DiffStatus::Deleted
        {
            file.path = p.to_string();
        }
    }
    files.extend(current);
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,5 @@
 use std::fs;
-fn old() {}
+fn new() {}
+fn extra() {}

 fn main() {}
diff --git a/added.txt b/added.txt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/added.txt
@@ -0,0 +1 @@
+hello
\\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 4444444..0000000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.md b/new name.md
similarity index 100%
rename from old name.md
rename to new name.md
diff --git a/logo.png b/logo.png
index 5555555..6666666 100644
Binary files a/logo.png and b/logo.png differ
";

    #[test]
    fn splits_files_with_status_and_counts() {
        let files = parse_git_diff(SHOW);
        let summary: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.path.as_str(),
                    f.status,
                    f.additions,
                    f.deletions,
                    f.binary,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("src/lib.rs", DiffStatus::Modified, 2, 1, false),
                ("added.txt", DiffStatus::Added, 1, 0, false),
                ("gone.txt", DiffStatus::Deleted, 0, 1, false),
                ("new name.md", DiffStatus::Renamed, 0, 0, false),
                ("logo.png", DiffStatus::Modified, 0, 0, true),
            ]
        );
        assert_eq!(files[3].old_path.as_deref(), Some("old name.md"));
        assert!(files[3].patch.is_none());
        assert!(
            files[0]
                .patch
                .as_deref()
                .unwrap()
                .starts_with("@@ -1,4 +1,5 @@")
        );
    }

    #[test]
    fn numbers_lines() {
        let files = parse_git_diff(SHOW);
        let lines = files[0].lines();
        let view: Vec<_> = lines
            .iter()
            .map(|l| (l.kind, l.old, l.new, l.text.as_str()))
            .collect();
        assert_eq!(
            view,
            [
                (LineKind::Hunk, None, None, "@@ -1,4 +1,5 @@"),
                (LineKind::Context, Some(1), Some(1), "use std::fs;"),
                (LineKind::Removed, Some(2), None, "fn old() {}"),
                (LineKind::Added, None, Some(2), "fn new() {}"),
                (LineKind::Added, None, Some(3), "fn extra() {}"),
                (LineKind::Context, Some(3), Some(4), ""),
                (LineKind::Context, Some(4), Some(5), "fn main() {}"),
            ]
        );
        let added = files[1].lines();
        assert_eq!(added[1].new, Some(1));
        assert_eq!(added[2].kind, LineKind::NoNewline);
    }

    #[test]
    fn commit_message_parts() {
        let c = CommitDetail {
            sha: "abc".into(),
            message: "Fix thing\n\nLonger explanation.\n".into(),
            author: "me".into(),
            date: "2026-11-13".into(),
            parents: vec![],
            files: parse_git_diff(SHOW),
            truncated: false,
        };
        assert_eq!(c.summary(), "Fix thing");
        assert_eq!(c.body(), "Longer explanation.");
        assert_eq!((c.total_additions(), c.total_deletions()), (3, 2));
    }
}
