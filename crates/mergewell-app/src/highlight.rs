//! Syntax colouring for the file viewer and diffs.
//!
//! Uses syntect with bat's syntax set (via two-face), which covers far more
//! languages than syntect's defaults (Kotlin, TOML, Dockerfile, ...).

use std::path::Path;
use std::sync::LazyLock;

use iced::Color;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// Bigger inputs are shown uncoloured so the UI stays responsive.
const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 8_000;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEME: LazyLock<Theme> = LazyLock::new(|| {
    let mut themes = ThemeSet::load_defaults().themes;
    themes
        .remove("base16-ocean.dark")
        .expect("syntect ships base16-ocean.dark")
});

/// A run of text in one colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub color: Color,
    pub text: String,
}

/// One line as coloured pieces, without the trailing newline.
pub type Line = Vec<Piece>;

/// Highlights `source` as the file at `path`. `None` if the language isn't
/// recognised or the input is too large.
pub fn file(path: &str, source: &str) -> Option<Vec<Line>> {
    if source.len() > MAX_BYTES || source.lines().count() > MAX_LINES {
        return None;
    }
    let mut h = Highlighter::for_path(path, source.lines().next())?;
    Some(LinesWithEndings::from(source).map(|l| h.line(l)).collect())
}

/// Stateful line-by-line highlighter, so multi-line strings and comments
/// carry over between lines.
pub struct Highlighter {
    inner: HighlightLines<'static>,
}

impl Highlighter {
    pub fn for_path(path: &str, first_line: Option<&str>) -> Option<Self> {
        let syntax = syntax_for(path, first_line)?;
        Some(Self {
            inner: HighlightLines::new(syntax, &THEME),
        })
    }

    /// Highlights one line (with or without its newline).
    pub fn line(&mut self, line: &str) -> Line {
        let with_newline;
        let input = if line.ends_with('\n') {
            line
        } else {
            with_newline = format!("{line}\n");
            &with_newline
        };
        match self.inner.highlight_line(input, &SYNTAXES) {
            Ok(ranges) => ranges
                .into_iter()
                .filter_map(|(style, text)| {
                    let text = text.trim_end_matches(['\n', '\r']).replace('\t', "    ");
                    (!text.is_empty()).then(|| Piece {
                        color: Color::from_rgb8(
                            style.foreground.r,
                            style.foreground.g,
                            style.foreground.b,
                        ),
                        text,
                    })
                })
                .collect(),
            Err(_) => plain(line),
        }
    }
}

/// An uncoloured line, for when highlighting isn't possible.
pub fn plain(line: &str) -> Line {
    let text = line.trim_end_matches(['\n', '\r']).replace('\t', "    ");
    vec![Piece {
        color: default_color(),
        text,
    }]
}

pub fn default_color() -> Color {
    THEME
        .settings
        .foreground
        .map(|c| Color::from_rgb8(c.r, c.g, c.b))
        .unwrap_or(Color::from_rgb8(0xc0, 0xc5, 0xce))
}

fn syntax_for(path: &str, first_line: Option<&str>) -> Option<&'static SyntaxReference> {
    let set: &'static SyntaxSet = &SYNTAXES;
    let name = Path::new(path).file_name()?.to_str()?;
    // Whole file names first (Dockerfile, Makefile), then the extension.
    set.find_syntax_by_extension(name)
        .or_else(|| {
            let ext = name.rsplit_once('.')?.1;
            set.find_syntax_by_extension(ext)
                .or_else(|| set.find_syntax_by_extension(&ext.to_ascii_lowercase()))
        })
        .or_else(|| first_line.and_then(|l| set.find_syntax_by_first_line(l)))
        .filter(|s| s.name != "Plain Text")
}

/// Highlights the lines of one file's diff. Each hunk starts fresh, since
/// hunks are disconnected pieces of the file. `None` if the language isn't
/// recognised or the diff is too large.
pub fn diff(path: &str, lines: &[mergewell_core::DiffLine]) -> Option<Vec<Line>> {
    use mergewell_core::LineKind;
    if lines.len() > MAX_LINES || lines.iter().map(|l| l.text.len()).sum::<usize>() > MAX_BYTES {
        return None;
    }
    let mut h = Highlighter::for_path(path, None)?;
    Some(
        lines
            .iter()
            .map(|l| match l.kind {
                LineKind::Hunk => {
                    if let Some(fresh) = Highlighter::for_path(path, None) {
                        h = fresh;
                    }
                    plain(&l.text)
                }
                LineKind::NoNewline => plain(&l.text),
                _ => h.line(&l.text),
            })
            .collect(),
    )
}

/// Coloured spans for one line, ready for `rich_text`.
pub fn spans(line: &Line) -> Vec<iced::widget::text::Span<'_, (), iced::Font>> {
    line.iter()
        .map(|p| iced::widget::span(p.text.as_str()).color(p.color))
        .collect()
}

/// A whole highlighted file as one monospace text block.
pub fn block<'a, M: 'a>(lines: &'a [Line]) -> iced::Element<'a, M> {
    let mut all = Vec::with_capacity(lines.len() * 4);
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            all.push(iced::widget::span("\n"));
        }
        all.extend(spans(line));
    }
    iced::widget::rich_text(all)
        .font(iced::Font::MONOSPACE)
        .size(13)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_known_languages() {
        for (path, src) in [
            ("src/main.rs", "fn main() { let x = \"hi\"; }\n"),
            ("App.kt", "fun main() { val x = \"hi\" }\n"),
            ("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
            ("Cargo.toml", "[package]\nname = \"x\"\n"),
            ("Dockerfile", "FROM rust:1\nRUN cargo build\n"),
            ("run", "#!/bin/sh\necho hi\n"),
        ] {
            let lines = file(path, src).unwrap_or_else(|| panic!("no syntax for {path}"));
            let colours: std::collections::HashSet<_> = lines
                .iter()
                .flatten()
                .map(|p| format!("{:?}", p.color))
                .collect();
            assert!(colours.len() > 1, "{path} came out in one colour");
            let rebuilt: String = lines[0].iter().map(|p| p.text.as_str()).collect();
            assert_eq!(rebuilt, src.lines().next().unwrap().replace('\t', "    "));
        }
    }

    #[test]
    fn unknown_or_huge_is_none() {
        assert!(file("notes.unknownext", "hello\n").is_none());
        assert!(file("big.rs", &"x\n".repeat(MAX_LINES + 1)).is_none());
    }

    #[test]
    fn state_carries_across_lines() {
        let mut h = Highlighter::for_path("a.rs", None).unwrap();
        let code = h.line("let a = 1;");
        let _open = h.line("/* start");
        let inside = h.line("let b = 2;");
        // Inside a block comment the whole line is one comment colour.
        assert_eq!(inside.len(), 1);
        assert!(code.len() > 1);
    }
}
