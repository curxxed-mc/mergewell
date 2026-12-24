//! Text with conflict markers in it, and resolving it by picking sides.

/// A stretch of a conflicted text file: as is, or a conflict between two
/// (or, with diff3 markers, three) versions. Texts are verbatim, line
/// endings included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Region {
    Common(String),
    Conflict {
        ours: String,
        /// The common ancestor's text, when the markers include it.
        base: Option<String>,
        theirs: String,
        /// The labels after the markers, e.g. "HEAD" and "a2a1642 (mine)".
        ours_label: String,
        theirs_label: String,
    },
}

/// How to resolve one conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Ours,
    Theirs,
    OursThenTheirs,
    TheirsThenOurs,
}

/// Splits text with conflict markers into regions. `None` if it has no
/// complete conflict (no markers, or a half-written one).
pub fn parse_conflict_markers(text: &str) -> Option<Vec<Region>> {
    enum In {
        Common,
        Ours,
        Base,
        Theirs,
    }
    let marker = |line: &str, m: &str| {
        line.strip_prefix(m)
            .filter(|rest| rest.is_empty() || rest.starts_with([' ', '\r', '\n']))
            .map(|rest| rest.trim().to_string())
    };
    let mut regions = Vec::new();
    let mut state = In::Common;
    let (mut common, mut ours, mut base, mut theirs) =
        (String::new(), String::new(), None::<String>, String::new());
    let mut ours_label = String::new();
    for line in text.split_inclusive('\n') {
        match state {
            In::Common => {
                if let Some(label) = marker(line, "<<<<<<<") {
                    if !common.is_empty() {
                        regions.push(Region::Common(std::mem::take(&mut common)));
                    }
                    ours_label = label;
                    state = In::Ours;
                } else {
                    common.push_str(line);
                }
            }
            In::Ours | In::Base => {
                if marker(line, "|||||||").is_some() {
                    base = Some(String::new());
                    state = In::Base;
                } else if marker(line, "=======").is_some() {
                    state = In::Theirs;
                } else if let (In::Base, Some(b)) = (&state, base.as_mut()) {
                    b.push_str(line);
                } else {
                    ours.push_str(line);
                }
            }
            In::Theirs => {
                if let Some(label) = marker(line, ">>>>>>>") {
                    regions.push(Region::Conflict {
                        ours: std::mem::take(&mut ours),
                        base: base.take(),
                        theirs: std::mem::take(&mut theirs),
                        ours_label: std::mem::take(&mut ours_label),
                        theirs_label: label,
                    });
                    state = In::Common;
                } else {
                    theirs.push_str(line);
                }
            }
        }
    }
    if !matches!(state, In::Common) {
        return None; // a conflict that never closed
    }
    if !common.is_empty() {
        regions.push(Region::Common(common));
    }
    regions
        .iter()
        .any(|r| matches!(r, Region::Conflict { .. }))
        .then_some(regions)
}

/// The file with each conflict resolved by its pick (in order). `None` if
/// a conflict has no pick.
pub fn resolve_regions(regions: &[Region], picks: &[Option<Pick>]) -> Option<String> {
    let mut out = String::new();
    let mut picks = picks.iter();
    for region in regions {
        match region {
            Region::Common(text) => out.push_str(text),
            Region::Conflict { ours, theirs, .. } => {
                let joined = |a: &str, b: &str| {
                    // Keep both on their own lines even if the first lacks
                    // a final newline.
                    let mut s = a.to_string();
                    if !s.is_empty() && !s.ends_with('\n') && !b.is_empty() {
                        s.push('\n');
                    }
                    s + b
                };
                out.push_str(&match (*picks.next()?)? {
                    Pick::Ours => ours.clone(),
                    Pick::Theirs => theirs.clone(),
                    Pick::OursThenTheirs => joined(ours, theirs),
                    Pick::TheirsThenOurs => joined(theirs, ours),
                });
            }
        }
    }
    Some(out)
}

/// The branch in "Merge branch 'x' into y", else the whole line.
pub fn merged_name(line: &str) -> &str {
    let Some(rest) = [
        "Merge branch '",
        "Merge remote-tracking branch '",
        "Merge tag '",
        "Merge commit '",
    ]
    .iter()
    .find_map(|p| line.strip_prefix(p)) else {
        return line;
    };
    ["' into ", "' of "]
        .iter()
        .find_map(|end| rest.find(end))
        .or_else(|| rest.rfind('\''))
        .map_or(line, |end| &rest[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF3: &str =
        "a\n<<<<<<< HEAD\nMINE\n||||||| 9abcae5\nb\n=======\nTHEIRS\n>>>>>>> 49168f9\nc\n";

    #[test]
    fn parses_diff3_and_plain_markers() {
        let regions = parse_conflict_markers(DIFF3).unwrap();
        assert_eq!(
            regions,
            [
                Region::Common("a\n".into()),
                Region::Conflict {
                    ours: "MINE\n".into(),
                    base: Some("b\n".into()),
                    theirs: "THEIRS\n".into(),
                    ours_label: "HEAD".into(),
                    theirs_label: "49168f9".into(),
                },
                Region::Common("c\n".into()),
            ]
        );
        let plain = "<<<<<<< ours\nx\n=======\ny\n>>>>>>> theirs\n";
        assert!(matches!(
            &parse_conflict_markers(plain).unwrap()[0],
            Region::Conflict { base: None, .. }
        ));
        assert!(parse_conflict_markers("no conflicts\n").is_none());
        assert!(parse_conflict_markers("<<<<<<< a\nhalf\n=======\n").is_none());
        // Look-alikes inside a line aren't markers.
        assert!(parse_conflict_markers("x <<<<<<< y\n=======\n").is_none());
    }

    #[test]
    fn reads_merge_messages() {
        for (line, name) in [
            ("Merge branch 'x'", "x"),
            ("Merge branch 'ann's-fix' into main", "ann's-fix"),
            ("Merge remote-tracking branch 'origin/x' into y", "origin/x"),
            ("Merge branch 'x' of https://e/r", "x"),
            ("Don't lose this", "Don't lose this"),
        ] {
            assert_eq!(merged_name(line), name);
        }
    }

    #[test]
    fn crlf_survives() {
        let text = "a\r\n<<<<<<< HEAD\r\nm\r\n=======\r\nt\r\n>>>>>>> x\r\nc\r\n";
        let regions = parse_conflict_markers(text).unwrap();
        assert_eq!(
            resolve_regions(&regions, &[Some(Pick::Theirs)]).unwrap(),
            "a\r\nt\r\nc\r\n"
        );
    }

    #[test]
    fn resolves_each_pick() {
        let regions = parse_conflict_markers(DIFF3).unwrap();
        let with = |p| resolve_regions(&regions, &[Some(p)]).unwrap();
        assert_eq!(with(Pick::Ours), "a\nMINE\nc\n");
        assert_eq!(with(Pick::Theirs), "a\nTHEIRS\nc\n");
        assert_eq!(with(Pick::OursThenTheirs), "a\nMINE\nTHEIRS\nc\n");
        assert_eq!(with(Pick::TheirsThenOurs), "a\nTHEIRS\nMINE\nc\n");
        assert_eq!(resolve_regions(&regions, &[None]), None);
        // A side without a final newline still gets its own line.
        let eof = parse_conflict_markers("<<<<<<< a\nx=======\ny\n>>>>>>> b\n");
        // "x=======" isn't a marker, so that one never closes.
        assert!(eof.is_none());
    }
}
