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
    pub email: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub parents: Vec<String>,
    pub files: Vec<FileDiff>,
    /// The file list was cut short (forges cap very large commits).
    pub truncated: bool,
    /// Whether it's part of the checked-out branch; `None` when browsing.
    pub on_head: Option<bool>,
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

    pub fn coauthors(&self) -> Vec<crate::Person> {
        crate::coauthors(&self.message)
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

/// One file's diff as hunks that can be staged, unstaged or discarded,
/// piece by piece. Parsed from git's own output, keeping every byte a patch
/// needs (`\r` included), so a patch rebuilt from it applies exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePatch {
    /// Everything before the first `@@`: `diff --git`, mode and index lines,
    /// `---`/`+++`. Each line ends in `\n`.
    pub header: String,
    pub hunks: Vec<Hunk>,
}

/// One `@@ … @@` section of a [`FilePatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// The whole `@@ -a,b +c,d @@ section` line, without the newline.
    pub header: String,
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub lines: Vec<HunkLine>,
}

/// A line of a [`Hunk`]: context, added or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkLine {
    /// [`LineKind::Context`], [`LineKind::Added`] or [`LineKind::Removed`].
    pub kind: LineKind,
    /// The content after the `+`/`-`/space, exactly as git printed it
    /// (a `\r` from a CRLF file stays).
    pub text: String,
    /// Followed by `\ No newline at end of file`. Kept on the line itself so
    /// a selection can't separate the two.
    pub no_newline: bool,
    pub old: Option<u32>,
    pub new: Option<u32>,
}

impl HunkLine {
    /// An added or removed line, the kind that can be selected.
    pub fn is_change(&self) -> bool {
        matches!(self.kind, LineKind::Added | LineKind::Removed)
    }
}

/// Which part of a [`FilePatch`] an action is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// These hunks, entirely (indexes into [`FilePatch::hunks`]).
    Hunks(Vec<usize>),
    /// Some changed lines of one hunk (indexes into [`Hunk::lines`]).
    Lines {
        hunk: usize,
        lines: std::collections::BTreeSet<usize>,
    },
}

/// What a patch from [`build_patch`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Apply the unstaged diff's selection to the index.
    Stage,
    /// Take the staged diff's selection back out of the index.
    Unstage,
    /// Take the unstaged diff's selection back out of the working tree.
    Discard,
}

/// Parses one file's `git diff` output into header and hunks. Splits on
/// `\n` only, so CRLF content survives. `None` for a diff with no hunks
/// (binary, mode-only, pure rename).
pub fn parse_file_patch(text: &str) -> Option<FilePatch> {
    let start = if text.starts_with("@@") {
        0
    } else {
        text.find("\n@@").map(|i| i + 1)?
    };
    let header = text[..start].to_string();
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    for raw in text[start..].split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        if line.starts_with("@@") {
            let (old_start, old_len, new_start, new_len) = parse_hunk_counts(line)?;
            old = old_start;
            new = new_start;
            hunks.push(Hunk {
                header: line.to_string(),
                old_start,
                old_len,
                new_start,
                new_len,
                lines: Vec::new(),
            });
            continue;
        }
        let hunk = hunks.last_mut()?;
        if line.starts_with('\\') {
            if let Some(last) = hunk.lines.last_mut() {
                last.no_newline = true;
            }
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b' ') => (LineKind::Context, &line[1..]),
            // An empty context line some tools write without its space.
            None => (LineKind::Context, ""),
            _ => return None,
        };
        let (o, n) = match kind {
            LineKind::Added => (None, Some(new)),
            LineKind::Removed => (Some(old), None),
            _ => (Some(old), Some(new)),
        };
        match kind {
            LineKind::Added => new += 1,
            LineKind::Removed => old += 1,
            _ => {
                old += 1;
                new += 1;
            }
        }
        hunk.lines.push(HunkLine {
            kind,
            text: text.to_string(),
            no_newline: false,
            old: o,
            new: n,
        });
    }
    (!hunks.is_empty()).then_some(FilePatch { header, hunks })
}

/// `@@ -12,5 +14 @@` → (12, 5, 14, 1); a missing count means 1.
fn parse_hunk_counts(line: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = line.split_whitespace().skip(1);
    let range = |s: &str| -> Option<(u32, u32)> {
        let s = s.get(1..)?;
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (a, b) = range(parts.next()?)?;
    let (c, d) = range(parts.next()?)?;
    Some((a, b, c, d))
}

/// Builds a patch holding just `selection` of `hunks`, for `git apply`:
/// as-is for [`Direction::Stage`], with `--reverse` for the others.
/// `None` if the selection changes nothing.
///
/// Lines left out follow `git add -p`'s editing rules. Staging: an
/// unselected `+` is dropped and an unselected `-` becomes context.
/// Unstaging or discarding (the patch is applied in reverse): an unselected
/// `-` is dropped and an unselected `+` becomes context. Either way the side
/// being matched against the file stays exactly as git showed it, and the
/// `@@` counts and later hunks' starts are recomputed.
///
/// The header is kept verbatim, except where the partial patch would make
/// it untrue; then it becomes a plain modification of the file, using the
/// path exactly as written in its `---`/`+++` line:
/// - a rename or copy (reversing it would undo the rename too);
/// - a new file whose "before" side is no longer empty, or a deleted file
///   whose "after" side isn't (git: "depends on old contents").
///
/// Mode changes are left out: hunk actions only ever touch content.
pub fn build_patch(
    header: &str,
    hunks: &[Hunk],
    selection: &Selection,
    direction: Direction,
) -> Option<String> {
    let reverse = direction != Direction::Stage;
    let picked_hunk = |h: usize| match selection {
        Selection::Hunks(list) => list.contains(&h),
        Selection::Lines { hunk, .. } => *hunk == h,
    };
    let picked_line = |h: usize, l: usize| match selection {
        Selection::Hunks(list) => list.contains(&h),
        Selection::Lines { hunk, lines } => *hunk == h && lines.contains(&l),
    };
    // The first line a side covers; for an empty side git names the line
    // before it.
    let first = |start: u32, len: u32| if len == 0 { start + 1 } else { start };
    let named = |first: i64, len: u32| if len == 0 { first - 1 } else { first };

    let mut body = String::new();
    let mut delta: i64 = 0; // new minus old lines of the hunks emitted so far
    let (mut old_total, mut new_total) = (0u32, 0u32);
    for (h, hunk) in hunks.iter().enumerate() {
        if !picked_hunk(h) {
            continue;
        }
        let mut lines = String::new();
        let (mut old_len, mut new_len) = (0u32, 0u32);
        let mut changed = false;
        for (l, line) in hunk.lines.iter().enumerate() {
            let selected = picked_line(h, l);
            let prefix = match (line.kind, selected, reverse) {
                (LineKind::Added, true, _) | (LineKind::Removed, true, _) => {
                    changed = true;
                    if line.kind == LineKind::Added {
                        '+'
                    } else {
                        '-'
                    }
                }
                (LineKind::Added, false, false) | (LineKind::Removed, false, true) => continue,
                _ => ' ',
            };
            match prefix {
                '+' => new_len += 1,
                '-' => old_len += 1,
                _ => {
                    old_len += 1;
                    new_len += 1;
                }
            }
            lines.push(prefix);
            lines.push_str(&line.text);
            lines.push('\n');
            if line.no_newline {
                lines.push_str("\\ No newline at end of file\n");
            }
        }
        if !changed {
            continue;
        }
        // The side matched against the file keeps git's numbers; the other
        // follows from the hunks emitted before this one.
        let (old_first, new_first) = if reverse {
            let new_first = i64::from(first(hunk.new_start, hunk.new_len));
            (new_first - delta, new_first)
        } else {
            let old_first = i64::from(first(hunk.old_start, hunk.old_len));
            (old_first, old_first + delta)
        };
        let section = hunk
            .header
            .get(2..)
            .and_then(|rest| rest.find("@@").map(|i| &rest[i + 2..]))
            .unwrap_or("");
        body.push_str(&format!(
            "@@ -{},{old_len} +{},{new_len} @@{section}\n",
            named(old_first, old_len),
            named(new_first, new_len),
        ));
        body.push_str(&lines);
        delta += i64::from(new_len) - i64::from(old_len);
        old_total += old_len;
        new_total += new_len;
    }
    if body.is_empty() {
        return None;
    }
    Some(patch_header(header, old_total == 0, new_total == 0) + &body)
}

/// The header for a partial patch; see [`build_patch`].
fn patch_header(header: &str, old_empty: bool, new_empty: bool) -> String {
    let has = |prefix: &str| header.lines().any(|l| l.starts_with(prefix));
    let plain = has("rename from ")
        || has("copy from ")
        || (has("new file mode") && !old_empty)
        || (has("deleted file mode") && !new_empty);
    if !plain {
        return header
            .split_inclusive('\n')
            .filter(|l| !l.starts_with("old mode ") && !l.starts_with("new mode "))
            .collect();
    }
    // The file as it is on the side that exists: `+++ b/…`, or for a
    // deleted file `--- a/…`. Quoted paths ("b/…") keep their quoting.
    let path_of = |prefix: &str| {
        header
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .filter(|p| *p != "/dev/null")
    };
    let swap = |path: &str, from: &str, to: &str| -> String {
        if let Some(rest) = path.strip_prefix('"') {
            format!("\"{to}{}", rest.strip_prefix(from).unwrap_or(rest))
        } else {
            format!("{to}{}", path.strip_prefix(from).unwrap_or(path))
        }
    };
    let (old, new) = match (path_of("+++ "), path_of("--- ")) {
        (Some(new), _) => (swap(new, "b/", "a/"), new.to_string()),
        (None, Some(old)) => (old.to_string(), swap(old, "a/", "b/")),
        (None, None) => return header.to_string(),
    };
    format!("diff --git {old} {new}\n--- {old}\n+++ {new}\n")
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
            on_head: None,
            email: String::new(),
        };
        assert_eq!(c.summary(), "Fix thing");
        assert_eq!(c.body(), "Longer explanation.");
        assert_eq!((c.total_additions(), c.total_deletions()), (3, 2));
    }

    const TWO_HUNKS: &str = "\
diff --git a/f.txt b/f.txt
index 1111111..2222222 100644
--- a/f.txt
+++ b/f.txt
@@ -1,4 +1,5 @@ fn one()
 a
-b
+B
+B2
 c
 d
@@ -10,3 +11,4 @@ fn two()
 j
+J
 k
 l
";

    fn sel(hunk: usize, lines: &[usize]) -> Selection {
        Selection::Lines {
            hunk,
            lines: lines.iter().copied().collect(),
        }
    }

    #[test]
    fn parses_hunks_keeping_headers_and_markers() {
        let p = parse_file_patch(TWO_HUNKS).unwrap();
        assert!(p.header.starts_with("diff --git a/f.txt b/f.txt\n"));
        assert!(p.header.ends_with("+++ b/f.txt\n"));
        assert_eq!(p.hunks.len(), 2);
        let h = &p.hunks[0];
        assert_eq!(
            (h.old_start, h.old_len, h.new_start, h.new_len),
            (1, 4, 1, 5)
        );
        assert_eq!(h.header, "@@ -1,4 +1,5 @@ fn one()");
        assert_eq!(h.lines.len(), 6);
        assert_eq!(
            (h.lines[1].kind, h.lines[1].old),
            (LineKind::Removed, Some(2))
        );
        assert_eq!(
            (h.lines[2].kind, h.lines[2].new),
            (LineKind::Added, Some(2))
        );

        let crlf = "@@ -1 +1 @@\n-x\r\n\\ No newline at end of file\n+y\r\n";
        let p = parse_file_patch(crlf).unwrap();
        assert_eq!(p.header, "");
        assert_eq!(p.hunks[0].lines[0].text, "x\r");
        assert!(p.hunks[0].lines[0].no_newline);
        assert!(!p.hunks[0].lines[1].no_newline);
        assert_eq!(p.hunks[0].lines.len(), 2);
    }

    #[test]
    fn whole_hunks_round_trip_and_reoffset_later_hunks() {
        let p = parse_file_patch(TWO_HUNKS).unwrap();
        // Both hunks: exactly git's patch.
        let both = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![0, 1]),
            Direction::Stage,
        );
        assert_eq!(both.unwrap(), TWO_HUNKS);
        // Only the second: its new start no longer counts the first's +1.
        let second = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![1]),
            Direction::Stage,
        )
        .unwrap();
        assert!(
            second.contains("\n@@ -10,3 +10,4 @@ fn two()\n"),
            "{second}"
        );
        // Reversed (unstage): the new side keeps git's numbers instead.
        let second = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![1]),
            Direction::Unstage,
        )
        .unwrap();
        assert!(
            second.contains("\n@@ -11,3 +11,4 @@ fn two()\n"),
            "{second}"
        );
    }

    #[test]
    fn staging_lines_drops_unpicked_adds_and_keeps_unpicked_removes() {
        let p = parse_file_patch(TWO_HUNKS).unwrap();
        // Stage only "+B2": "-b" stays as context, "+B" goes.
        let patch = build_patch(&p.header, &p.hunks, &sel(0, &[3]), Direction::Stage).unwrap();
        let body = &patch[patch.find("@@").unwrap()..];
        assert_eq!(body, "@@ -1,4 +1,5 @@ fn one()\n a\n b\n+B2\n c\n d\n");
        // Stage only "-b".
        let patch = build_patch(&p.header, &p.hunks, &sel(0, &[1]), Direction::Stage).unwrap();
        let body = &patch[patch.find("@@").unwrap()..];
        assert_eq!(body, "@@ -1,4 +1,3 @@ fn one()\n a\n-b\n c\n d\n");
    }

    #[test]
    fn reversing_lines_drops_unpicked_removes_and_keeps_unpicked_adds() {
        let p = parse_file_patch(TWO_HUNKS).unwrap();
        // Discard only "+B": "-b" is dropped, "+B2" stays as context.
        let patch = build_patch(&p.header, &p.hunks, &sel(0, &[2]), Direction::Discard).unwrap();
        let body = &patch[patch.find("@@").unwrap()..];
        assert_eq!(body, "@@ -1,4 +1,5 @@ fn one()\n a\n+B\n B2\n c\n d\n");
        // The second hunk's old start shifts when the first is partial.
        let both = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![0, 1]),
            Direction::Discard,
        )
        .unwrap();
        assert!(both.contains("\n@@ -10,3 +11,4 @@ fn two()\n"), "{both}");
    }

    #[test]
    fn nothing_selected_is_none() {
        let p = parse_file_patch(TWO_HUNKS).unwrap();
        // Context lines only.
        assert_eq!(
            build_patch(&p.header, &p.hunks, &sel(0, &[0, 4]), Direction::Stage),
            None
        );
        assert_eq!(
            build_patch(
                &p.header,
                &p.hunks,
                &Selection::Hunks(vec![]),
                Direction::Stage
            ),
            None
        );
        // Discarding an unpicked-only remove: dropped, nothing left.
        assert_eq!(
            build_patch(&p.header, &p.hunks, &sel(1, &[0, 2]), Direction::Discard),
            None
        );
    }

    #[test]
    fn headers_become_plain_where_a_partial_patch_needs_it() {
        let new_file = "\
diff --git a/n.txt b/n.txt
new file mode 100644
index 0000000..1234567
--- /dev/null
+++ b/n.txt
@@ -0,0 +1,3 @@
+1
+2
+3
";
        let p = parse_file_patch(new_file).unwrap();
        // Staging part of a new file: the "before" side is still empty, so
        // it stays a new file.
        let stage = build_patch(&p.header, &p.hunks, &sel(0, &[0, 1]), Direction::Stage).unwrap();
        assert!(stage.starts_with(new_file.split("@@").next().unwrap()));
        assert!(stage.ends_with("@@ -0,0 +1,2 @@\n+1\n+2\n"), "{stage}");
        // Unstaging all of it removes the file again: still a new file.
        let all = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![0]),
            Direction::Unstage,
        )
        .unwrap();
        assert!(all.contains("new file mode"));
        // Unstaging part of it: lines remain, so a plain modification.
        let part = build_patch(&p.header, &p.hunks, &sel(0, &[1]), Direction::Unstage).unwrap();
        assert_eq!(
            part,
            "diff --git a/n.txt b/n.txt\n--- a/n.txt\n+++ b/n.txt\n@@ -1,2 +1,3 @@\n 1\n+2\n 3\n"
        );

        let renamed = "\
diff --git a/old name.txt b/new name.txt
similarity index 80%
rename from old name.txt
rename to new name.txt
index 1111111..2222222 100644
--- a/old name.txt
+++ b/new name.txt
@@ -1 +1 @@
-x
+y
";
        let p = parse_file_patch(renamed).unwrap();
        let patch = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![0]),
            Direction::Unstage,
        )
        .unwrap();
        assert!(
            patch.starts_with("diff --git a/new name.txt b/new name.txt\n--- a/new name.txt\n+++ b/new name.txt\n@@"),
            "{patch}"
        );

        let mode = "\
diff --git a/s.sh b/s.sh
old mode 100644
new mode 100755
index 1111111..2222222
--- a/s.sh
+++ b/s.sh
@@ -1 +1 @@
-x
+y
";
        let p = parse_file_patch(mode).unwrap();
        let patch = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![0]),
            Direction::Stage,
        )
        .unwrap();
        assert!(!patch.contains("mode"), "{patch}");
    }

    #[test]
    fn no_newline_marker_travels_with_its_line() {
        let text = "\
diff --git a/f b/f
--- a/f
+++ b/f
@@ -1,2 +1,2 @@
 a
-b
\\ No newline at end of file
+b
";
        let p = parse_file_patch(text).unwrap();
        // Staging the whole hunk reproduces the marker after "-b".
        let all = build_patch(
            &p.header,
            &p.hunks,
            &Selection::Hunks(vec![0]),
            Direction::Stage,
        )
        .unwrap();
        assert_eq!(all, text);
        // Staging just "+b": "-b" turns into context and keeps its marker.
        let add = build_patch(&p.header, &p.hunks, &sel(0, &[2]), Direction::Stage).unwrap();
        assert!(
            add.ends_with(" b\n\\ No newline at end of file\n+b\n"),
            "{add}"
        );
    }
}
