//! Reading history: who wrote a commit, filtered and paged logs, one file's
//! history, and blame.

use crate::{Error, Repository, Result};

/// Someone named on a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// As recorded in the commit; may be a forge's noreply address.
    pub email: String,
}

/// Text to show on one line, without the characters that could make it
/// look like something else: control characters, and marks that change the
/// direction text runs in.
pub fn plain_line(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{2028}' | '\u{2029}'
                    | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

/// The people in a message's `Co-authored-by:` trailers (its last
/// paragraph), each once.
pub fn coauthors(message: &str) -> Vec<Person> {
    let mut found: Vec<Person> = Vec::new();
    let lines: Vec<&str> = message.trim_end().lines().collect();
    let Some(blank) = lines.iter().rposition(|l| l.trim().is_empty()) else {
        return found; // only a summary
    };
    for line in &lines[blank + 1..] {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("co-authored-by") {
            continue;
        }
        let value = value.trim();
        let (name, email) = match value.rsplit_once('<') {
            Some((name, rest)) => (name.trim(), rest.trim_end_matches('>').trim()),
            None => (value, ""),
        };
        let same = |p: &Person| {
            if email.is_empty() {
                p.name == name
            } else {
                p.email.eq_ignore_ascii_case(email)
            }
        };
        if !(name.is_empty() && email.is_empty()) && !found.iter().any(same) {
            found.push(Person {
                name: plain_line(if name.is_empty() { email } else { name }),
                email: plain_line(email),
            });
        }
    }
    found
}

/// One commit from [`Repository::history`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: String,
    pub summary: String,
    pub author: String,
    pub email: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub coauthors: Vec<Person>,
}

/// What a history search looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryFilter {
    /// Text in the message, any case.
    Message(String),
    /// Text in the author's name or email, any case.
    Author(String),
    /// Text in the path of a file it changed, any case.
    Path(String),
    /// Exactly this file, followed through renames.
    File(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryQuery {
    /// A full ref from [`Repository::branch_ref`]; HEAD if `None`.
    pub rev: Option<String>,
    pub filter: Option<HistoryFilter>,
    pub skip: usize,
    pub limit: usize,
}

/// A line of a file and the commit that last changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    /// All zeros for a line that isn't committed yet.
    pub sha: String,
    pub author: String,
    pub email: String,
    /// `YYYY-MM-DD`, in the author's time zone.
    pub date: String,
    pub summary: String,
    pub text: String,
}

impl BlameLine {
    pub fn committed(&self) -> bool {
        self.sha.bytes().any(|b| b != b'0')
    }
}

impl Repository {
    /// Commits matching `query`, newest first. Empty for a repo with no
    /// commits yet.
    pub fn history(&self, query: &HistoryQuery) -> Result<Vec<CommitInfo>> {
        if !self.has_commits() {
            return Ok(Vec::new());
        }
        let mut args: Vec<String> = [
            "log",
            "-z",
            "--no-show-signature",
            "--no-color",
            "--date=short",
            // Messages can't contain NUL, so it's safe between fields.
            "--format=%H%x00%an%x00%ae%x00%ad%x00%B",
        ]
        .map(String::from)
        .to_vec();
        args.push(format!("-n{}", query.limit));
        args.push(format!("--skip={}", query.skip));
        let mut paths = Vec::new();
        let mut literal = false;
        match &query.filter {
            None => {}
            Some(HistoryFilter::Message(text)) => {
                args.extend(["--fixed-strings".into(), "--regexp-ignore-case".into()]);
                args.push(format!("--grep={text}"));
            }
            Some(HistoryFilter::Author(text)) => {
                args.extend(["--fixed-strings".into(), "--regexp-ignore-case".into()]);
                args.push(format!("--author={text}"));
            }
            Some(HistoryFilter::Path(text)) => {
                let mut pattern = String::new();
                for c in text.chars() {
                    if matches!(c, '*' | '?' | '[' | ']' | '\\') {
                        pattern.push('\\');
                    }
                    pattern.push(c);
                }
                paths.push(format!(":(top,icase)*{pattern}*"));
            }
            Some(HistoryFilter::File(path)) => {
                args.push("--follow".into());
                paths.push(path.clone());
                literal = true;
            }
        }
        let rev = query.rev.as_deref().unwrap_or("HEAD");
        if rev != "HEAD" && !rev.starts_with("refs/") {
            return Err(Error::GitCommand {
                command: "log".into(),
                stderr: format!("{rev:?} isn't a branch"),
            });
        }
        args.push(rev.into());
        args.push("--".into());
        args.extend(paths);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let env: &[(&str, &str)] = if literal {
            &[("GIT_LITERAL_PATHSPECS", "1")]
        } else {
            &[]
        };
        Ok(parse_log(&self.git_env(&args, env)?))
    }

    /// The commits of local branches that the primary remote doesn't have yet (as of
    /// the last fetch): they have no page on the forge.
    pub fn unpushed(&self) -> Result<Vec<String>> {
        let Some(remote) = self.primary_remote().filter(|_| self.has_commits()) else {
            return Ok(Vec::new());
        };
        let out = self.git(&[
            "rev-list",
            "HEAD",
            "--branches",
            "--not",
            &format!("--remotes={}", remote.name),
            "--",
        ])?;
        Ok(out.lines().map(str::to_string).collect())
    }

    /// Whether `sha` is part of the current branch.
    pub fn is_on_head(&self, sha: &str) -> bool {
        self.git(&["merge-base", "--is-ancestor", sha, "HEAD"])
            .is_ok()
    }

    /// Who last changed each line of `path`, as it is on disk.
    pub fn blame(&self, path: &str) -> Result<Vec<BlameLine>> {
        let out = self.git_raw(
            &["blame", "--porcelain", "--no-progress", "--", path],
            None,
            &[0],
        )?;
        parse_blame(&String::from_utf8_lossy(&out)).ok_or_else(|| Error::GitCommand {
            command: "blame".into(),
            stderr: "unexpected output".into(),
        })
    }
}

fn parse_log(out: &str) -> Vec<CommitInfo> {
    // -z ends every commit with a NUL too, so it's all five-field records.
    let fields: Vec<&str> = out.split('\0').collect();
    fields
        .as_chunks::<5>()
        .0
        .iter()
        .map(|f| CommitInfo {
            sha: f[0].trim().to_string(),
            author: plain_line(f[1]),
            email: plain_line(f[2]),
            date: f[3].to_string(),
            summary: plain_line(f[4].lines().next().unwrap_or_default()),
            coauthors: coauthors(f[4]),
        })
        .collect()
}

/// `git blame --porcelain`: a header per line, with a commit's details only
/// the first time it's seen, then the line itself after a tab.
fn parse_blame(out: &str) -> Option<Vec<BlameLine>> {
    #[derive(Default, Clone)]
    struct Details {
        author: String,
        email: String,
        time: i64,
        zone: i64,
        summary: String,
    }
    let mut seen: std::collections::HashMap<String, Details> = Default::default();
    let mut lines = Vec::new();
    let mut sha = String::new();
    for line in out.split_terminator('\n') {
        if let Some(text) = line.strip_prefix('\t') {
            let d = seen.get(&sha)?;
            lines.push(BlameLine {
                sha: sha.clone(),
                author: d.author.clone(),
                email: d.email.clone(),
                date: date(d.time.saturating_add(d.zone)),
                summary: d.summary.clone(),
                text: text.strip_suffix('\r').unwrap_or(text).to_string(),
            });
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key.len() >= 40 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            sha = key.to_string();
            seen.entry(sha.clone()).or_default();
            continue;
        }
        let d = seen.get_mut(&sha)?;
        match key {
            "author" => d.author = plain_line(value),
            "author-mail" => d.email = plain_line(value.trim_matches(['<', '>'])),
            "author-time" => d.time = value.parse().unwrap_or(0),
            "author-tz" => d.zone = zone_seconds(value),
            "summary" => d.summary = plain_line(value),
            _ => {}
        }
    }
    Some(lines)
}

/// "+0530" in seconds.
fn zone_seconds(zone: &str) -> i64 {
    // A crafted commit can claim any zone, and any time (see `date`).
    let n: i64 = zone.parse::<i64>().unwrap_or(0).clamp(-2400, 2400);
    (n / 100) * 3600 + (n % 100) * 60
}

/// `YYYY-MM-DD` for seconds since 1970 (days-to-civil, Gregorian).
fn date(seconds: i64) -> String {
    let seconds = seconds.clamp(-62_135_596_800, 253_402_300_799); // years 1–9999
    let z = seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_coauthors_in_the_trailers_only() {
        let people = coauthors(
            "Fix it\n\nCo-authored-by: not me <x@y>\n\nCo-authored-by: Ann B <ann@example.com>\n\
             co-AUTHORED-by: Bot <1+bot@users.noreply.github.com>\nSigned-off-by: Z <z@z>\n\
             Co-authored-by: Ann Again <ANN@example.com>\nCo-authored-by: Just Name\n",
        );
        let shown: Vec<_> = people
            .iter()
            .map(|p| (p.name.as_str(), p.email.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Ann B", "ann@example.com"),
                ("Bot", "1+bot@users.noreply.github.com"),
                ("Just Name", ""),
            ]
        );
        assert!(coauthors("Co-authored-by: summary only <a@b>").is_empty());
        assert!(coauthors("").is_empty());
    }

    #[test]
    fn coauthors_survive_windows_line_endings() {
        let people = coauthors("Fix\r\n\r\nBody\r\n  \r\nCo-authored-by: Ann <a@b>\r\n");
        assert_eq!(people.len(), 1);
        assert_eq!(
            (people[0].name.as_str(), people[0].email.as_str()),
            ("Ann", "a@b")
        );
    }

    #[test]
    fn names_cant_play_tricks() {
        assert_eq!(plain_line("a\u{202e}b\u{2066}c\n\u{7}d\u{200f}"), "abcd");
        assert_eq!(plain_line("Zoë 日本 👩‍💻"), "Zoë 日本 👩‍💻");
        assert_eq!(
            coauthors("x\n\nCo-authored-by: A\u{202e}B <e>")[0].name,
            "AB"
        );
    }

    #[test]
    fn dates() {
        // Nonsense from a crafted commit doesn't overflow.
        assert_eq!(zone_seconds("+9223372036854775807"), 86_400);
        assert_eq!(date(i64::MAX), "9999-12-31");
        assert_eq!(date(i64::MIN), "0001-01-01");
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(-1), "1969-12-31");
        assert_eq!(zone_seconds("+0530"), 19_800);
        assert_eq!(zone_seconds("-0330"), -12_600);
    }

    #[test]
    fn parses_blame_with_repeated_commits() {
        let sha = "a".repeat(40);
        let zero = "0".repeat(40);
        let out = format!(
            "{sha} 1 1 1\nauthor Ann\nauthor-mail <ann@e>\nauthor-time 0\nauthor-tz +0000\n\
             summary First\nfilename f\n\tone\r\n{zero} 2 2 1\nauthor Not Committed Yet\n\
             author-mail <n>\nauthor-time 86400\nauthor-tz +0000\nsummary x\nfilename f\n\t\n\
             {sha} 3 3 1\n\t\tthree\n"
        );
        let lines = parse_blame(&out).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            (lines[0].text.as_str(), lines[0].committed()),
            ("one", true)
        );
        assert_eq!((lines[1].text.as_str(), lines[1].committed()), ("", false));
        assert_eq!(lines[2].text, "\tthree");
        assert_eq!(
            (lines[2].author.as_str(), lines[2].email.as_str()),
            ("Ann", "ann@e")
        );
        assert_eq!(lines[2].date, "1970-01-01");
    }
}
