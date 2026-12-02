//! The Settings screen: Appearance (theme) and Accounts.

use iced::widget::{Space, button, column, container, row, rule, scrollable, text};
use iced::{Border, Color, Element, Fill, Length, Theme};

use crate::SettingsMsg;
use crate::browser::flat_tab;
use crate::{Message, bold};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Appearance,
    Accounts,
    Shortcuts,
}

/// The theme saved as `name`, if it's one iced knows.
pub fn theme_named(name: &str) -> Option<Theme> {
    Theme::ALL.iter().find(|t| t.to_string() == name).cloned()
}

/// The whole screen. `accounts` is the Accounts section, built by its own
/// module; `chosen` is the saved theme name (`None`: follow the system).
pub fn view<'a>(
    tab: SettingsTab,
    accounts: Element<'a, Message>,
    chosen: Option<&'a str>,
    code_scheme: Option<&'a str>,
    current: &Theme,
) -> Element<'a, Message> {
    let header = row![
        text("Settings").size(24).font(bold()).width(Fill),
        text(crate::VERSION).size(12).style(text::secondary),
        button("Done")
            .on_press(Message::Settings(SettingsMsg::HideAccounts))
            .padding([8, 16]),
    ]
    .spacing(12)
    .align_y(iced::Center);

    let tabs = column![
        row![
            flat_tab(
                "Appearance",
                tab == SettingsTab::Appearance,
                Message::Settings(SettingsMsg::SettingsTabPicked(SettingsTab::Appearance))
            ),
            flat_tab(
                "Accounts",
                tab == SettingsTab::Accounts,
                Message::Settings(SettingsMsg::SettingsTabPicked(SettingsTab::Accounts))
            ),
            flat_tab(
                "Shortcuts",
                tab == SettingsTab::Shortcuts,
                Message::Settings(SettingsMsg::SettingsTabPicked(SettingsTab::Shortcuts))
            ),
        ]
        .spacing(2),
        rule::horizontal(1),
    ];

    let body = match tab {
        SettingsTab::Appearance => appearance(chosen, code_scheme, current),
        SettingsTab::Accounts => accounts,
        SettingsTab::Shortcuts => shortcuts(),
    };
    column![header, tabs, body].spacing(14).into()
}

/// The keyboard shortcut list.
fn shortcuts<'a>() -> Element<'a, Message> {
    let rows = crate::shortcuts::LIST.iter().map(|(keys, what)| {
        row![
            container(text(*keys).size(13).font(iced::Font::MONOSPACE)).width(Length::Fixed(200.0)),
            text(*what).size(13),
        ]
        .spacing(12)
        .align_y(iced::Center)
        .into()
    });
    scrollable(
        column![
            text(
                "Ctrl is Cmd on macOS. ↑, ↓ and Space only act when you're not typing \
                  in a box; Ctrl shortcuts and Esc work anywhere."
            )
            .size(12)
            .style(text::secondary),
            column(rows).spacing(8),
        ]
        .spacing(12),
    )
    .height(Fill)
    .into()
}

/// "Follow system" plus a card for every built-in theme, each drawn in its
/// own colours. Picking one applies it straight away.
fn appearance<'a>(
    chosen: Option<&'a str>,
    code_scheme: Option<&'a str>,
    current: &Theme,
) -> Element<'a, Message> {
    let system = theme_card(
        "Follow system",
        "Light or dark, like your desktop",
        &Theme::Dark,
        chosen.is_none(),
        Message::Settings(SettingsMsg::ThemePicked(None)),
    );
    let cards = Theme::ALL.iter().map(|theme| {
        let name = theme.to_string();
        let selected = chosen == Some(name.as_str());
        let mode = if theme.extended_palette().is_dark {
            "Dark"
        } else {
            "Light"
        };
        theme_card(
            name.clone(),
            mode,
            theme,
            selected,
            Message::Settings(SettingsMsg::ThemePicked(Some(name))),
        )
    });
    scrollable(
        column![
            text("Theme").size(16).font(bold()),
            row(std::iter::once(system).chain(cards))
                .spacing(10)
                .wrap()
                .vertical_spacing(10),
            Space::new().height(8),
            text("Code colours").size(16).font(bold()),
            text(format!(
                "Any scheme works on any theme: colours too close to the background are \
                 lightened or darkened until they're readable (contrast at least {}:1).",
                crate::highlight::MIN_CONTRAST
            ))
            .size(12)
            .style(text::secondary),
            code_schemes(code_scheme, current),
        ]
        .spacing(10)
        .padding(iced::Padding::ZERO.right(12)),
    )
    .height(Fill)
    .into()
}

/// A preview card: the theme's background, its name in its text colour,
/// and swatches of its accent colours.
fn theme_card<'a>(
    name: impl Into<String>,
    caption: &'a str,
    theme: &Theme,
    selected: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let palette = theme.palette();
    let swatch = |color: Color| {
        container(Space::new())
            .width(18)
            .height(18)
            .style(move |_| container::Style {
                background: Some(color.into()),
                border: Border {
                    radius: 4.0.into(),
                    ..Border::default()
                },
                ..container::Style::default()
            })
    };
    let content = column![
        text(name.into()).size(14).font(bold()).color(palette.text),
        text(caption).size(11).color(Color {
            a: 0.7,
            ..palette.text
        }),
        row![
            swatch(palette.primary),
            swatch(palette.success),
            swatch(palette.warning),
            swatch(palette.danger),
        ]
        .spacing(6),
    ]
    .spacing(6);

    let background = palette.background;
    let accent = palette.primary;
    button(content)
        .width(Length::Fixed(184.0))
        .padding(12)
        .on_press(on_press)
        .style(move |current: &Theme, status| {
            // The ring shows in the current theme's accent, so it's visible
            // whichever theme is applied.
            let ring = if selected {
                current.palette().primary
            } else if matches!(status, button::Status::Hovered) {
                accent
            } else {
                Color {
                    a: 0.25,
                    ..current.palette().text
                }
            };
            button::Style {
                background: Some(background.into()),
                border: Border {
                    color: ring,
                    width: if selected { 2.5 } else { 1.0 },
                    radius: 10.0.into(),
                },
                ..button::Style::default()
            }
        })
        .into()
}

/// "Match theme" plus a card per code colour scheme, each showing sample
/// code on the current background, contrast-fixed like real code.
fn code_schemes<'a>(chosen: Option<&'a str>, current: &Theme) -> Element<'a, Message> {
    let background = current.palette().background;
    let default = if current.extended_palette().is_dark {
        crate::highlight::DEFAULT_DARK_SCHEME
    } else {
        crate::highlight::DEFAULT_LIGHT_SCHEME
    };
    let matching = code_card(
        format!("Match theme ({default})"),
        default,
        background,
        chosen.is_none(),
        Message::Settings(SettingsMsg::CodeThemePicked(None)),
    );
    let cards = crate::highlight::schemes().map(|name| {
        code_card(
            name.to_string(),
            name,
            background,
            chosen == Some(name),
            Message::Settings(SettingsMsg::CodeThemePicked(Some(name.to_string()))),
        )
    });
    row(std::iter::once(matching).chain(cards))
        .spacing(10)
        .wrap()
        .vertical_spacing(10)
        .into()
}

fn code_card<'a>(
    label: String,
    scheme: &str,
    background: Color,
    selected: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let lines = crate::highlight::preview(scheme, background);
    let mut spans: Vec<iced::widget::text::Span<'a, (), iced::Font>> = Vec::new();
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            spans.push(iced::widget::span("\n"));
        }
        spans.extend(
            line.into_iter()
                .map(|(t, color)| iced::widget::span(t).color(color)),
        );
    }
    let content = column![
        text(label).size(12).font(bold()),
        iced::widget::rich_text(spans)
            .font(iced::Font::MONOSPACE)
            .size(11),
    ]
    .spacing(6);
    button(content)
        .width(Length::Fixed(236.0))
        .padding(10)
        .on_press(on_press)
        .style(move |current: &Theme, status| {
            let palette = current.extended_palette();
            let ring = if selected {
                palette.primary.base.color
            } else if matches!(status, button::Status::Hovered) {
                palette.background.strong.color
            } else {
                palette.background.weak.color
            };
            button::Style {
                background: Some(background.into()),
                text_color: palette.background.base.text,
                border: Border {
                    color: ring,
                    width: if selected { 2.5 } else { 1.0 },
                    radius: 10.0.into(),
                },
                ..button::Style::default()
            }
        })
        .into()
}
