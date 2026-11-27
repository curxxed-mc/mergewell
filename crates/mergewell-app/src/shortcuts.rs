//! Keyboard shortcuts: which key does what, given what's on screen.
//!
//! Only key presses no widget used reach here (iced's `keyboard::listen`),
//! so typing in a text box never triggers a shortcut by accident.

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

use crate::browser::Tab;
use crate::{App, BrowseMsg, LauncherMsg, LocalMsg, Message, SettingsMsg, View};

/// Every shortcut, for the list in Settings. Ctrl is Cmd on macOS.
pub const LIST: &[(&str, &str)] = &[
    ("Ctrl+K  or  Ctrl+O", "Open a repository"),
    ("Ctrl+1 … Ctrl+5", "Switch tabs"),
    ("↑  ↓", "Previous / next file in Changes"),
    ("Space", "Stage or unstage the selected file"),
    ("Ctrl+Enter", "Commit (also inside the description)"),
    ("Ctrl+Shift+F", "Fetch"),
    ("Ctrl+Shift+L", "Pull"),
    ("Ctrl+Shift+P", "Push"),
    ("F5", "Refresh from disk"),
    ("Ctrl+,", "Settings"),
    ("Ctrl+/", "This list"),
    ("Esc", "Close the menu, launcher or screen on top"),
];

/// The message a key press stands for right now, if any.
pub fn resolve(app: &App, key: &Key, mods: Modifiers) -> Option<Message> {
    let ctrl = mods.command();
    let shift = mods.shift();
    let plain = !ctrl && !mods.alt() && !mods.logo();

    // Anywhere.
    match key.as_ref() {
        Key::Named(Named::Escape) => return Some(Message::Escape),
        Key::Character(c) if ctrl && !shift => match c.to_lowercase().as_str() {
            "k" | "o" => return Some(LauncherMsg::ShowLauncher.into()),
            "," => return Some(SettingsMsg::ShowSettings.into()),
            "/" => return Some(SettingsMsg::ShowShortcuts.into()),
            _ => {}
        },
        _ => {}
    }

    // The rest act on the open repo, so not while something covers it.
    let covered = app.launcher_open
        || app.menu_open
        || app.accounts_ui.is_some()
        || app.my_repos.visible
        || app.switching_repo;
    if covered {
        return None;
    }
    let idle = app.busy.is_none();

    // Tabs by position: Ctrl+1 is the first tab shown.
    if ctrl
        && !shift
        && let Key::Character(c) = key.as_ref()
        && let Ok(n @ 1..=9) = c.parse::<usize>()
    {
        let tabs = match &app.view {
            View::Local(repo) => repo.tabs(),
            View::Remote(repo) => repo.tabs(),
            View::Empty => Vec::new(),
        };
        return tabs
            .get(n - 1)
            .map(|&tab| BrowseMsg::TabSelected(tab).into());
    }

    let View::Local(repo) = &app.view else {
        return None;
    };
    let on_changes = repo.tab() == Tab::Changes;
    match key.as_ref() {
        Key::Named(Named::F5) if plain && idle => Some(LocalMsg::Refresh.into()),
        Key::Named(Named::Enter) if ctrl && idle && on_changes => Some(LocalMsg::Commit.into()),
        Key::Named(Named::ArrowUp) if plain && on_changes => repo
            .neighbor_change(-1)
            .map(|p| LocalMsg::SelectChange(p).into()),
        Key::Named(Named::ArrowDown) if plain && on_changes => repo
            .neighbor_change(1)
            .map(|p| LocalMsg::SelectChange(p).into()),
        Key::Named(Named::Space) if plain && idle && on_changes => repo
            .selected_change()
            .map(|(path, staged)| LocalMsg::ToggleStage(path, !staged).into()),
        Key::Character(c) if ctrl && shift && idle => match c.to_lowercase().as_str() {
            "f" if repo.can_fetch() => Some(LocalMsg::Fetch.into()),
            "l" if repo.can_pull() => Some(LocalMsg::Pull.into()),
            "p" if repo.can_push() => Some(LocalMsg::Push.into()),
            _ => None,
        },
        _ => None,
    }
}
