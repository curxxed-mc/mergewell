//! Syntax colouring for the file viewer and diffs.
//!
//! Uses syntect with bat's syntax set (via two-face), which covers far more
//! languages than syntect's defaults (Kotlin, TOML, Dockerfile, ...).

use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use iced::Color;
use syntect::easy::ScopeRangeIterator;
use syntect::highlighting::{Highlighter as StyleLookup, Theme, ThemeSet};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// Bigger inputs are shown uncoloured so the UI stays responsive.
const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 8_000;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEMES: LazyLock<(Theme, Theme)> = LazyLock::new(|| {
    let mut themes = ThemeSet::load_defaults().themes;
    let dark = themes
        .remove("base16-ocean.dark")
        .expect("syntect ships base16-ocean.dark");
    let light = themes
        .remove("InspiredGitHub")
        .expect("syntect ships InspiredGitHub");
    (dark, light)
});
static DARK: LazyLock<StyleLookup<'static>> = LazyLock::new(|| StyleLookup::new(&THEMES.0));
static LIGHT: LazyLock<StyleLookup<'static>> = LazyLock::new(|| StyleLookup::new(&THEMES.1));

/// Whether the app theme is light, so code uses the light palette.
static USE_LIGHT: AtomicBool = AtomicBool::new(false);

/// Switches code colours to match a light or dark app theme. Already
/// highlighted text follows too, since every piece knows both colours.
pub fn set_light(light: bool) {
    USE_LIGHT.store(light, Ordering::Relaxed);
}

fn use_light() -> bool {
    USE_LIGHT.load(Ordering::Relaxed)
}

/// A run of text in one colour, with its colour in both palettes.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub dark: Color,
    pub light: Color,
    pub text: String,
}

impl Piece {
    /// The colour for the current app theme.
    pub fn color(&self) -> Color {
        if use_light() { self.light } else { self.dark }
    }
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
/// carry over between lines. Parses once and looks up each piece's colour
/// in both palettes, so they split the line identically.
pub struct Highlighter {
    parse: ParseState,
    scopes: ScopeStack,
}

impl Highlighter {
    pub fn for_path(path: &str, first_line: Option<&str>) -> Option<Self> {
        let syntax = syntax_for(path, first_line)?;
        Some(Self {
            parse: ParseState::new(syntax),
            scopes: ScopeStack::new(),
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
        let Ok(ops) = self.parse.parse_line(input, &SYNTAXES) else {
            return plain(line);
        };
        let rgb = |c: syntect::highlighting::Color| Color::from_rgb8(c.r, c.g, c.b);
        let mut pieces: Line = Vec::new();
        for (range, op) in ScopeRangeIterator::new(&ops, input) {
            if self.scopes.apply(op).is_err() {
                return plain(line);
            }
            let text = input[range]
                .trim_end_matches(['\n', '\r'])
                .replace('\t', "    ");
            if text.is_empty() {
                continue;
            }
            let stack = self.scopes.as_slice();
            let dark = rgb(DARK.style_for_stack(stack).foreground);
            let light = rgb(LIGHT.style_for_stack(stack).foreground);
            match pieces.last_mut() {
                // Neighbours in the same colours become one piece.
                Some(last) if last.dark == dark && last.light == light => last.text.push_str(&text),
                _ => pieces.push(Piece { dark, light, text }),
            }
        }
        pieces
    }
}

/// An uncoloured line, for when highlighting isn't possible.
pub fn plain(line: &str) -> Line {
    let text = line.trim_end_matches(['\n', '\r']).replace('\t', "    ");
    vec![Piece {
        dark: foreground(&THEMES.0, Color::from_rgb8(0xc0, 0xc5, 0xce)),
        light: foreground(&THEMES.1, Color::from_rgb8(0x32, 0x32, 0x32)),
        text,
    }]
}

/// Plain code text colour for the current app theme.
pub fn default_color() -> Color {
    if use_light() {
        foreground(&THEMES.1, Color::from_rgb8(0x32, 0x32, 0x32))
    } else {
        foreground(&THEMES.0, Color::from_rgb8(0xc0, 0xc5, 0xce))
    }
}

fn foreground(theme: &Theme, fallback: Color) -> Color {
    theme
        .settings
        .foreground
        .map(|c| Color::from_rgb8(c.r, c.g, c.b))
        .unwrap_or(fallback)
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
        .map(|p| iced::widget::span(p.text.as_str()).color(p.color()))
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
                .map(|p| format!("{:?}", p.dark))
                .collect();
            assert!(colours.len() > 1, "{path} came out in one colour");
            let rebuilt: String = lines[0].iter().map(|p| p.text.as_str()).collect();
            assert_eq!(rebuilt, src.lines().next().unwrap().replace('\t', "    "));
        }
    }

    #[test]
    fn light_palette_differs_and_splits_the_same() {
        let lines = file("src/main.rs", "fn main() { let x = \"hi\"; }\n").unwrap();
        assert!(lines[0].iter().any(|p| p.dark != p.light));
        set_light(true);
        assert_eq!(lines[0][0].color(), lines[0][0].light);
        set_light(false);
        assert_eq!(lines[0][0].color(), lines[0][0].dark);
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
