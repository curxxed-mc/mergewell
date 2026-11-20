//! The Settings screen: Appearance (theme) and Accounts.

use iced::widget::{Space, button, column, container, row, rule, scrollable, text};
use iced::{Border, Color, Element, Fill, Length, Theme};

use crate::browser::flat_tab;
use crate::{Message, bold};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Appearance,
    Accounts,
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
) -> Element<'a, Message> {
    let header = row![
        text("Settings").size(24).font(bold()).width(Fill),
        button("Done")
            .on_press(Message::HideAccounts)
            .padding([8, 16]),
    ]
    .align_y(iced::Center);

    let tabs = column![
        row![
            flat_tab(
                "Appearance",
                tab == SettingsTab::Appearance,
                Message::SettingsTabPicked(SettingsTab::Appearance)
            ),
            flat_tab(
                "Accounts",
                tab == SettingsTab::Accounts,
                Message::SettingsTabPicked(SettingsTab::Accounts)
            ),
        ]
        .spacing(2),
        rule::horizontal(1),
    ];

    let body = match tab {
        SettingsTab::Appearance => appearance(chosen),
        SettingsTab::Accounts => accounts,
    };
    column![header, tabs, body].spacing(14).into()
}

/// "Follow system" plus a card for every built-in theme, each drawn in its
/// own colours. Picking one applies it straight away.
fn appearance(chosen: Option<&str>) -> Element<'_, Message> {
    let system = theme_card(
        "Follow system",
        "Light or dark, like your desktop",
        &Theme::Dark,
        chosen.is_none(),
        Message::ThemePicked(None),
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
            Message::ThemePicked(Some(name)),
        )
    });
    scrollable(
        column![
            text("Theme").size(16).font(bold()),
            row(std::iter::once(system).chain(cards))
                .spacing(10)
                .wrap()
                .vertical_spacing(10),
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
