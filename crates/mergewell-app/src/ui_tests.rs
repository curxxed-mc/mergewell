//! Headless UI tests for keyboard shortcuts: the real view, real key
//! presses, and the same routing as the running app (widgets see a key
//! first; only keys they leave alone reach [`shortcuts::resolve`]).
//!
//! Each test works on a throwaway repo (a clone of a local bare remote)
//! with throwaway account and state files, so nothing personal is touched.

use std::path::{Path, PathBuf};
use std::process::Command;

use iced::event::Status;
use iced::keyboard::key::Named;
use iced::keyboard::{self, Key, Modifiers};
use iced::{Event, widget};
use iced_test::Simulator;

use crate::browser::Tab;
use crate::local::{COMMIT_BODY, COMMIT_SUMMARY};
use crate::settings::SettingsTab;
use crate::{
    AccountStore, App, BrowseMsg, LauncherMsg, LocalMsg, Message, SettingsMsg, View, shortcuts,
    state,
};

/// A scratch directory removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mergewell-ui-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A clone with an upstream, one pushed commit and two edited files.
fn repo(scratch: &Scratch) -> PathBuf {
    let seed = scratch.0.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&seed, &["config", k, v]);
    }
    std::fs::write(seed.join("a.txt"), "a\n").unwrap();
    std::fs::write(seed.join("b.txt"), "b\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "first"]);
    git(&scratch.0, &["clone", "-q", "--bare", "seed", "remote.git"]);
    git(&scratch.0, &["clone", "-q", "remote.git", "work"]);
    let work = scratch.0.join("work");
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&work, &["config", k, v]);
    }
    std::fs::write(work.join("a.txt"), "a changed\n").unwrap();
    std::fs::write(work.join("b.txt"), "b changed\n").unwrap();
    work
}

fn app(scratch: &Scratch) -> App {
    App::new(
        AccountStore::load(scratch.0.join("accounts.json")),
        state::AppState::load(scratch.0.join("state.json")),
    )
}

/// The app with the scratch repo open on the Changes tab.
fn app_with_repo(scratch: &Scratch) -> App {
    let mut app = app(scratch);
    app.open(repo(scratch), true);
    assert!(matches!(app.view, View::Local(_)), "{:?}", app.error);
    let _ = app.update(BrowseMsg::TabSelected(Tab::Changes).into());
    app
}

fn key_events(key: Key, mods: Modifiers, text: Option<&str>) -> [Event; 2] {
    let physical = keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified);
    [
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key.clone(),
            physical_key: physical,
            location: keyboard::Location::Standard,
            modifiers: mods,
            text: text.map(Into::into),
            repeat: false,
        }),
        Event::Keyboard(keyboard::Event::KeyReleased {
            key: key.clone(),
            modified_key: key,
            physical_key: physical,
            location: keyboard::Location::Standard,
            modifiers: mods,
        }),
    ]
}

fn ch(c: &str) -> Key {
    Key::Character(c.into())
}

const NONE: Modifiers = Modifiers::empty();
const CTRL: Modifiers = Modifiers::CTRL;
const CTRL_SHIFT: Modifiers = Modifiers::CTRL.union(Modifiers::SHIFT);

/// What one key press does, like the running app: the widgets get it
/// first; if none uses it, the shortcut it stands for (if any). Returns
/// whether a widget used it, and the messages produced either way.
fn press_in(
    sim: &mut Simulator<'_, Message>,
    app: &App,
    key: Key,
    mods: Modifiers,
    text: Option<&str>,
) -> (Status, Vec<Message>) {
    let status = sim.simulate(key_events(key.clone(), mods, text))[0];
    // As in the app: ask whether a text box has focus first.
    let typing = sim.find(iced_test::selector::is_focused()).is_ok();
    let shortcut = match status {
        Status::Ignored => shortcuts::resolve(app, &key, mods, typing),
        Status::Captured => None,
    };
    (status, shortcut.into_iter().collect())
}

/// Presses a key with nothing focused, applies what it does to the app,
/// and returns the messages.
fn press(app: &mut App, key: Key, mods: Modifiers) -> Vec<Message> {
    let messages = {
        let mut sim = iced_test::simulator(app.view());
        let (_, mut shortcut) = press_in(&mut sim, app, key, mods, None);
        let mut messages: Vec<Message> = sim.into_messages().collect();
        messages.append(&mut shortcut);
        messages
    };
    for m in messages.clone() {
        let _ = app.update(m);
    }
    messages
}

fn local(app: &App) -> &crate::local::LocalRepo {
    match &app.view {
        View::Local(repo) => repo,
        _ => panic!("no repo open"),
    }
}

fn staged(app: &App) -> Vec<String> {
    local(app)
        .changes()
        .iter()
        .filter(|c| c.staged.is_some())
        .map(|c| c.path.clone())
        .collect()
}

/// Checklist 1: keys typed into a box stay in the box.
#[test]
fn typing_in_a_box_never_triggers_shortcuts() {
    let scratch = Scratch::new("typing");
    let mut app = app_with_repo(&scratch);
    let before = staged(&app);
    let selected_before = local(&app).selected_change().map(|c| c.0);
    let (statuses, messages) = {
        let mut sim = iced_test::simulator(app.view());
        sim.click(widget::Id::new(COMMIT_SUMMARY)).unwrap();
        let mut statuses = Vec::new();
        let mut shortcuts = Vec::new();
        for (key, text) in [
            (ch("f"), Some("f")),
            (ch("i"), Some("i")),
            (ch("x"), Some("x")),
            (Key::Named(Named::Space), Some(" ")),
            (Key::Named(Named::ArrowUp), None),
            (Key::Named(Named::ArrowDown), None),
            (Key::Named(Named::F5), None),
        ] {
            let (status, mut found) = press_in(&mut sim, &app, key.clone(), NONE, text);
            statuses.push((key, status));
            shortcuts.append(&mut found);
        }
        let mut messages: Vec<Message> = sim.into_messages().collect();
        messages.append(&mut shortcuts);
        (statuses, messages)
    };
    // Letters and Space are the box's; ↑/↓ a single-line box ignores, but
    // they still mustn't move the file selection while you're typing.
    for (key, status) in &statuses {
        if matches!(key, Key::Character(_) | Key::Named(Named::Space)) {
            assert_eq!(*status, Status::Captured, "{key:?} escaped the summary box");
        }
    }
    let shortcuts: Vec<_> = messages
        .iter()
        .filter(|m| !matches!(m, Message::Local(LocalMsg::CommitSummaryChanged(_))))
        .collect();
    // F5 isn't a typing key, so it may still refresh; nothing else may fire.
    assert!(
        shortcuts
            .iter()
            .all(|m| matches!(m, Message::Local(LocalMsg::Refresh))),
        "{shortcuts:?}"
    );
    for m in messages {
        let _ = app.update(m);
    }
    assert_eq!(app.commit_summary, "fix ");
    assert_eq!(staged(&app), before, "staging changed while typing");
    assert_eq!(local(&app).selected_change().map(|c| c.0), selected_before);
}

/// Checklist 1, the risky part: Ctrl+Shift+P while typing.
#[test]
fn push_shortcut_while_typing() {
    let scratch = Scratch::new("push-typing");
    let app = app_with_repo(&scratch);
    let mut sim = iced_test::simulator(app.view());
    sim.click(widget::Id::new(COMMIT_SUMMARY)).unwrap();
    let (status, found) = press_in(&mut sim, &app, ch("p"), CTRL_SHIFT, None);
    // Nothing to push here, so even if the box lets it through, no push.
    assert!(found.is_empty(), "{status:?} {found:?}");
}

/// Checklist 2: arrows move through Changes, Space stages.
#[test]
fn arrows_and_space_in_changes() {
    let scratch = Scratch::new("changes");
    let mut app = app_with_repo(&scratch);
    let first = local(&app).changes()[0].path.clone();
    let second = local(&app).changes()[1].path.clone();
    // Opening the repo may already select the first change.
    let _ = app.update(LocalMsg::SelectChange(first.clone()).into());

    press(&mut app, Key::Named(Named::ArrowDown), NONE);
    assert_eq!(local(&app).selected_change().unwrap().0, second);
    // At the bottom it stays put.
    assert!(press(&mut app, Key::Named(Named::ArrowDown), NONE).is_empty());
    press(&mut app, Key::Named(Named::ArrowUp), NONE);
    assert_eq!(local(&app).selected_change().unwrap().0, first);
    assert!(press(&mut app, Key::Named(Named::ArrowUp), NONE).is_empty());

    press(&mut app, Key::Named(Named::Space), NONE);
    assert_eq!(staged(&app), std::slice::from_ref(&first));
    press(&mut app, Key::Named(Named::Space), NONE);
    assert!(staged(&app).is_empty());
}

/// Checklist 3: Ctrl+Enter commits from the description box; Enter
/// still makes a new line.
#[test]
fn ctrl_enter_commits_from_the_description() {
    let scratch = Scratch::new("commit");
    let mut app = app_with_repo(&scratch);
    let first = local(&app).changes()[0].path.clone();
    let _ = app.update(LocalMsg::SelectChange(first).into());
    press(&mut app, Key::Named(Named::Space), NONE);
    app.commit_summary = "Change a".into();

    let mut sim = iced_test::simulator(app.view());
    sim.click(widget::Id::new(COMMIT_BODY)).unwrap();
    let (enter, _) = press_in(&mut sim, &app, Key::Named(Named::Enter), NONE, Some("\n"));
    let (ctrl_enter, found) = press_in(&mut sim, &app, Key::Named(Named::Enter), CTRL, None);
    let messages: Vec<Message> = sim.into_messages().chain(found).collect();
    assert_eq!(enter, Status::Captured);
    assert_eq!(ctrl_enter, Status::Captured);
    let commits = messages
        .iter()
        .filter(|m| matches!(m, Message::Local(LocalMsg::Commit)))
        .count();
    assert_eq!(commits, 1, "{messages:?}");
    assert!(
        messages
            .iter()
            .any(|m| matches!(m, Message::Local(LocalMsg::CommitBodyAction(_)))),
        "Enter didn't edit the description"
    );
}

/// Checklist 3: with no summary, Ctrl+Enter doesn't start a commit.
#[test]
fn ctrl_enter_without_a_summary_does_nothing() {
    let scratch = Scratch::new("no-summary");
    let mut app = app_with_repo(&scratch);
    let first = local(&app).changes()[0].path.clone();
    let _ = app.update(LocalMsg::SelectChange(first).into());
    press(&mut app, Key::Named(Named::Space), NONE);
    press(&mut app, Key::Named(Named::Enter), CTRL);
    assert_eq!(app.busy, None, "a commit started");
}

/// Checklist 4: Ctrl+number picks tabs by position.
#[test]
fn ctrl_numbers_pick_tabs_by_position() {
    let scratch = Scratch::new("tabs");
    let mut app = app_with_repo(&scratch);
    for (n, tab) in [("2", Tab::Files), ("3", Tab::Commits), ("1", Tab::Changes)] {
        press(&mut app, ch(n), CTRL);
        assert_eq!(local(&app).tab(), tab, "Ctrl+{n}");
    }
    // No forge (the remote is a folder) and no stashes: three tabs only.
    assert!(press(&mut app, ch("4"), CTRL).is_empty());

    let _ = app.update(LocalMsg::StashChanges.into());
    assert_eq!(local(&app).tabs().len(), 4);
    press(&mut app, ch("4"), CTRL);
    assert_eq!(local(&app).tab(), Tab::Stashes);
}

/// Checklist 5: fetch/pull/push and refresh follow the buttons.
#[test]
fn sync_shortcuts_follow_the_buttons() {
    let scratch = Scratch::new("sync");
    let mut app = app_with_repo(&scratch);
    let resolve = |app: &App, key: Key, mods| shortcuts::resolve(app, &key, mods, false);

    assert!(matches!(
        resolve(&app, ch("f"), CTRL_SHIFT),
        Some(Message::Local(LocalMsg::Fetch))
    ));
    assert!(matches!(
        resolve(&app, ch("l"), CTRL_SHIFT),
        Some(Message::Local(LocalMsg::Pull))
    ));
    assert!(matches!(
        resolve(&app, Key::Named(Named::F5), NONE),
        Some(Message::Local(LocalMsg::Refresh))
    ));
    // Nothing to push yet, like the greyed-out button.
    assert!(resolve(&app, ch("p"), CTRL_SHIFT).is_none());

    // After a local commit there is.
    git(&local(&app).workdir.clone(), &["commit", "-qam", "local"]);
    let _ = app.update(LocalMsg::Refresh.into());
    assert!(matches!(
        resolve(&app, ch("p"), CTRL_SHIFT),
        Some(Message::Local(LocalMsg::Push))
    ));

    // Nothing fires while something is running.
    app.busy = Some("Fetching…");
    assert!(resolve(&app, ch("p"), CTRL_SHIFT).is_none());
    assert!(resolve(&app, Key::Named(Named::F5), NONE).is_none());
}

/// Checklist 6: overlays block repo shortcuts; Esc closes the top one.
#[test]
fn overlays_block_repo_shortcuts() {
    let scratch = Scratch::new("overlays");
    let mut app = app_with_repo(&scratch);

    press(&mut app, ch("k"), CTRL);
    assert!(app.launcher_open);
    assert!(press(&mut app, ch("2"), CTRL).is_empty());
    assert_eq!(local(&app).tab(), Tab::Changes);
    press(&mut app, Key::Named(Named::Escape), NONE);
    assert!(!app.launcher_open);

    app.menu_open = true;
    assert!(press(&mut app, ch("2"), CTRL).is_empty());
    press(&mut app, Key::Named(Named::Escape), NONE);
    assert!(!app.menu_open);

    press(&mut app, ch(","), CTRL);
    assert!(app.accounts_ui.is_some());
    assert!(press(&mut app, Key::Named(Named::F5), NONE).is_empty());
    press(&mut app, Key::Named(Named::Escape), NONE);
    assert!(app.accounts_ui.is_none());

    press(&mut app, ch("/"), CTRL);
    assert!(app.accounts_ui.is_some());
    assert_eq!(app.settings_tab, SettingsTab::Shortcuts);
}

/// Checklist 7: the launcher opens from anywhere, even with nothing open.
#[test]
fn launcher_opens_from_the_start_screen() {
    let scratch = Scratch::new("start");
    for key in ["k", "o"] {
        let mut app = app(&scratch);
        let messages = press(&mut app, ch(key), CTRL);
        assert!(
            matches!(
                messages.as_slice(),
                [Message::Launcher(LauncherMsg::ShowLauncher)]
            ),
            "Ctrl+{key}: {messages:?}"
        );
    }
    let mut app = app(&scratch);
    assert!(
        press(&mut app, ch(","), CTRL)
            .iter()
            .any(|m| matches!(m, Message::Settings(SettingsMsg::ShowSettings)))
    );
}

/// The ↑/↓/Space shortcuts first ask iced, through a task, whether a text
/// box has focus. This runs that path in iced's headless runtime with the
/// real program, so a task that never answers would fail here.
#[test]
fn arrow_keys_work_through_the_real_runtime() {
    use iced_test::emulator::{self, Emulator};
    use iced_test::futures::futures::channel::mpsc;

    let scratch = Scratch::new("emulator");
    let work = repo(&scratch);
    let base = scratch.0.clone();
    let program = iced::application(
        move || {
            let mut app = App::new(
                AccountStore::load(base.join("accounts.json")),
                state::AppState::load(base.join("state.json")),
            );
            app.open(work.clone(), true);
            let _ = app.update(BrowseMsg::TabSelected(Tab::Changes).into());
            let first = local(&app).changes()[0].path.clone();
            let _ = app.update(LocalMsg::SelectChange(first).into());
            (app, iced::Task::none())
        },
        App::update,
        App::view,
    );

    let (sender, mut receiver) = mpsc::channel(100);
    let mut emu = Emulator::new(
        sender,
        &program,
        emulator::Mode::Immediate,
        iced::Size::new(1000.0, 720.0),
    );
    let mut pump = |emu: &mut Emulator<_>| {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(2) {
            match receiver.try_recv() {
                Ok(emulator::Event::Action(action)) => emu.perform(&program, action),
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
    };
    pump(&mut emu);
    emu.update(&program, Message::Key(Key::Named(Named::ArrowDown), NONE));
    pump(&mut emu);

    let (app, _) = emu.into_state();
    let second = local(&app).changes()[1].path.clone();
    assert_eq!(local(&app).selected_change().map(|c| c.0), Some(second));
}
