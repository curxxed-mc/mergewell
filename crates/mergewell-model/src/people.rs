//! Who a commit names: authors and coauthors.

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
}
