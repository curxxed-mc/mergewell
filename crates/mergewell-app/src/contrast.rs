//! Text colours that stay readable on what they're drawn on, in every
//! theme. iced's text styles use a fixed palette colour whatever the
//! background: the Dark theme's "success" green is too dark for the status
//! bar, and "secondary" text is exactly the colour of a selected row.

use iced::widget::text;
use iced::{Color, Theme};

use crate::highlight::readable;

/// Gives the colour text is drawn on, for a theme.
pub type Background = fn(&Theme) -> Color;

/// Which of iced's text colours to start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Primary,
    Secondary,
    Success,
    Danger,
}

impl Tone {
    /// The colour iced's matching `text::` style uses.
    fn base(self, theme: &Theme) -> Color {
        match self {
            Tone::Primary => theme.palette().primary,
            Tone::Secondary => theme.extended_palette().secondary.base.color,
            Tone::Success => theme.palette().success,
            Tone::Danger => theme.palette().danger,
        }
    }
}

/// `tone` in `theme`, made lighter or darker (keeping its hue) until it's
/// readable on `background`: WCAG contrast of at least 4.5:1.
pub fn on(theme: &Theme, tone: Tone, background: Color) -> Color {
    readable(tone.base(theme), background)
}

/// A text style for `tone` on whatever `background` gives for the theme.
pub fn style(tone: Tone, background: Background) -> impl Fn(&Theme) -> text::Style {
    move |theme| text::Style {
        color: Some(on(theme, tone, background(theme))),
    }
}

/// The status bar's background.
pub fn status_bar(theme: &Theme) -> Color {
    theme.extended_palette().background.weak.color
}

/// A selected row in a list (a `button::secondary`).
pub fn selected_row(theme: &Theme) -> Color {
    theme.extended_palette().secondary.base.color
}

/// The page itself.
pub fn page(theme: &Theme) -> Color {
    theme.palette().background
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::{MIN_CONTRAST, contrast};

    #[test]
    fn readable_in_every_theme() {
        let backgrounds: [(&str, Background); 3] = [
            ("status bar", status_bar),
            ("selected row", selected_row),
            ("page", page),
        ];
        for theme in Theme::ALL {
            for (name, background) in backgrounds {
                let bg = background(theme);
                for tone in [Tone::Primary, Tone::Secondary, Tone::Success, Tone::Danger] {
                    let ratio = contrast(on(theme, tone, bg), bg);
                    assert!(
                        ratio >= MIN_CONTRAST - 0.01,
                        "{theme}: {tone:?} on {name} is {ratio:.2}:1"
                    );
                }
            }
        }
    }

    #[test]
    fn the_two_reported_cases_were_unreadable_before() {
        // What the plain iced styles gave in the Dark theme.
        let dark = Theme::Dark;
        let success = Tone::Success.base(&dark);
        assert!(contrast(success, status_bar(&dark)) < 3.0);
        let secondary = Tone::Secondary.base(&dark);
        assert!(contrast(secondary, selected_row(&dark)) < 1.01);
    }
}
