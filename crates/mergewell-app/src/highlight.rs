//! Syntax colouring for the file viewer and diffs.
//!
//! Uses syntect with bat's syntax set (via two-face), which covers far more
//! languages than syntect's defaults (Kotlin, TOML, Dockerfile, ...).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use iced::Color;
use syntect::easy::ScopeRangeIterator;
use syntect::highlighting::{Highlighter as StyleLookup, Theme};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

/// Bigger inputs are shown uncoloured so the UI stays responsive.
const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 8_000;

/// Code text must stand out from the background at least this much
/// (WCAG's contrast ratio; 4.5 is the bar for normal-size text).
pub const MIN_CONTRAST: f32 = 4.5;

/// Used when the code colours follow the app theme.
pub const DEFAULT_DARK_SCHEME: &str = "base16-ocean.dark";
pub const DEFAULT_LIGHT_SCHEME: &str = "InspiredGitHub";

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static SCHEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

/// The code colour schemes offered in Settings. The ANSI/base16 ones are
/// left out: they encode terminal palette slots, not real colours.
pub fn schemes() -> impl Iterator<Item = &'static str> {
    EmbeddedLazyThemeSet::theme_names()
        .iter()
        .filter(|n| {
            !matches!(
                n,
                EmbeddedThemeName::Ansi | EmbeddedThemeName::Base16 | EmbeddedThemeName::Base16_256
            )
        })
        .map(|n| n.as_name())
}

fn scheme(name: &str) -> &'static Theme {
    let name = schemes()
        .find(|n| *n == name)
        .unwrap_or(DEFAULT_DARK_SCHEME);
    let id = EmbeddedLazyThemeSet::theme_names()
        .iter()
        .find(|n| n.as_name() == name)
        .copied()
        .unwrap_or(EmbeddedThemeName::Base16OceanDark);
    SCHEMES.get(id)
}

/// Every distinct scope stack seen while highlighting, numbered. Pieces of
/// text keep the number, so their colour can be looked up again for any
/// scheme and background without re-highlighting.
#[derive(Default)]
struct Interner {
    stacks: Vec<Vec<Scope>>,
    ids: HashMap<Vec<Scope>, u32>,
}

static STACKS: LazyLock<Mutex<Interner>> = LazyLock::new(Mutex::default);

fn intern(stack: &[Scope]) -> u32 {
    let mut interner = STACKS.lock().expect("highlight interner");
    if let Some(&id) = interner.ids.get(stack) {
        return id;
    }
    let id = interner.stacks.len() as u32;
    interner.stacks.push(stack.to_vec());
    interner.ids.insert(stack.to_vec(), id);
    id
}

/// Plain text: the scheme's default foreground.
const PLAIN: u32 = u32::MAX;

/// The scheme and background colours are resolved for, and the colours
/// resolved so far (indexed by scope stack id).
struct Palette {
    scheme: &'static Theme,
    lookup: StyleLookup<'static>,
    background: Color,
    plain: Color,
    resolved: Vec<Option<Color>>,
}

impl Palette {
    fn new(scheme: &'static Theme, background: Color) -> Self {
        Self {
            scheme,
            lookup: StyleLookup::new(scheme),
            background,
            plain: readable(foreground(scheme), background),
            resolved: Vec::new(),
        }
    }

    fn color(&mut self, id: u32) -> Color {
        if id == PLAIN {
            return self.plain;
        }
        let i = id as usize;
        if let Some(Some(c)) = self.resolved.get(i) {
            return *c;
        }
        let color = {
            let interner = STACKS.lock().expect("highlight interner");
            match interner.stacks.get(i) {
                Some(stack) => readable(
                    rgb(self.lookup.style_for_stack(stack).foreground),
                    self.background,
                ),
                None => self.plain,
            }
        };
        if self.resolved.len() <= i {
            self.resolved.resize(i + 1, None);
        }
        self.resolved[i] = Some(color);
        color
    }
}

static CURRENT: LazyLock<Mutex<Palette>> = LazyLock::new(|| {
    Mutex::new(Palette::new(
        scheme(DEFAULT_DARK_SCHEME),
        Color::from_rgb8(0x20, 0x22, 0x25),
    ))
});

/// Colours code with `scheme_name` over `background`, fixing any colour
/// that would be hard to read on it. Already highlighted text follows.
pub fn configure(scheme_name: &str, background: Color) {
    let scheme = scheme(scheme_name);
    let mut current = CURRENT.lock().expect("highlight palette");
    if std::ptr::eq(current.scheme, scheme) && current.background == background {
        return;
    }
    *current = Palette::new(scheme, background);
}

/// A run of text in one colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// Which kind of code this is (an interned scope stack).
    style: u32,
    pub text: String,
}

impl Piece {
    /// The colour for the current scheme and background.
    pub fn color(&self) -> Color {
        CURRENT.lock().expect("highlight palette").color(self.style)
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
/// carry over between lines.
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
            let style = intern(self.scopes.as_slice());
            match pieces.last_mut() {
                Some(last) if last.style == style => last.text.push_str(&text),
                _ => pieces.push(Piece { style, text }),
            }
        }
        pieces
    }
}

/// An uncoloured line, for when highlighting isn't possible.
pub fn plain(line: &str) -> Line {
    let text = line.trim_end_matches(['\n', '\r']).replace('\t', "    ");
    vec![Piece { style: PLAIN, text }]
}

/// Plain code text colour for the current scheme and background.
pub fn default_color() -> Color {
    CURRENT.lock().expect("highlight palette").plain
}

const PREVIEW_SOURCE: &str =
    "// greet everyone\nfn main() {\n    let n = 42;\n    println!(\"hi {n}\");\n}\n";

/// Sample code as lines of (text, colour).
pub type PreviewLines = Vec<Vec<(String, Color)>>;

/// Previews by scheme name and background colour.
type PreviewCache = HashMap<(String, [u8; 4]), PreviewLines>;

static PREVIEWS: LazyLock<Mutex<PreviewCache>> = LazyLock::new(Mutex::default);

/// A few lines of sample code in `scheme_name` over `background`, with the
/// same contrast fixing as real code. Cached.
pub fn preview(scheme_name: &str, background: Color) -> PreviewLines {
    let key = (scheme_name.to_string(), background.into_rgba8());
    if let Some(lines) = PREVIEWS.lock().expect("previews").get(&key) {
        return lines.clone();
    }
    let lines = file("preview.rs", PREVIEW_SOURCE).unwrap_or_default();
    let mut palette = Palette::new(scheme(scheme_name), background);
    let colored: PreviewLines = lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|p| (p.text.clone(), palette.color(p.style)))
                .collect()
        })
        .collect();
    PREVIEWS
        .lock()
        .expect("previews")
        .insert(key, colored.clone());
    colored
}

fn rgb(c: syntect::highlighting::Color) -> Color {
    Color::from_rgb8(c.r, c.g, c.b)
}

fn foreground(theme: &Theme) -> Color {
    theme
        .settings
        .foreground
        .map(rgb)
        .unwrap_or(Color::from_rgb8(0xc0, 0xc5, 0xce))
}

/// WCAG relative luminance.
fn luminance(c: Color) -> f32 {
    let channel = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// WCAG contrast ratio, from 1 (identical) to 21 (black on white).
pub fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `fg`, or the closest colour to it that's readable on `bg`: mixed towards
/// white on dark backgrounds and black on light ones, keeping its hue.
pub fn readable(fg: Color, bg: Color) -> Color {
    let fg = Color { a: 1.0, ..fg };
    if contrast(fg, bg) >= MIN_CONTRAST {
        return fg;
    }
    let target = if contrast(Color::WHITE, bg) >= contrast(Color::BLACK, bg) {
        Color::WHITE
    } else {
        Color::BLACK
    };
    for step in 1..=20 {
        let t = step as f32 / 20.0;
        let mixed = Color::from_rgb(
            fg.r + (target.r - fg.r) * t,
            fg.g + (target.g - fg.g) * t,
            fg.b + (target.b - fg.b) * t,
        );
        if contrast(mixed, bg) >= MIN_CONTRAST {
            return mixed;
        }
    }
    target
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
            let colours: std::collections::HashSet<_> =
                lines.iter().flatten().map(|p| p.style).collect();
            assert!(colours.len() > 1, "{path} came out in one colour");
            let rebuilt: String = lines[0].iter().map(|p| p.text.as_str()).collect();
            assert_eq!(rebuilt, src.lines().next().unwrap().replace('\t', "    "));
        }
    }

    #[test]
    fn fixes_unreadable_colours_and_keeps_good_ones() {
        let white = Color::WHITE;
        let black = Color::BLACK;
        let navy = Color::from_rgb8(0x1a, 0x1b, 0x26);
        assert!(contrast(readable(white, white), white) >= MIN_CONTRAST);
        assert!(contrast(readable(black, black), black) >= MIN_CONTRAST);
        let purple = Color::from_rgb8(0x40, 0x20, 0x60);
        let fixed = readable(purple, navy);
        assert!(contrast(fixed, navy) >= MIN_CONTRAST);
        // Still purple-ish: blue stays above green.
        assert!(fixed.b > fixed.g);
        let fine = Color::from_rgb8(0xc0, 0xca, 0xf5);
        assert_eq!(readable(fine, navy), fine);
    }

    #[test]
    fn every_scheme_is_readable_on_dark_and_light() {
        for bg in [Color::from_rgb8(0x1a, 0x1b, 0x26), Color::WHITE] {
            for name in schemes() {
                for line in preview(name, bg) {
                    for (text, color) in line {
                        assert!(
                            contrast(color, bg) >= MIN_CONTRAST - 0.01,
                            "{name}: {text:?} unreadable on {bg:?}"
                        );
                    }
                }
            }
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
