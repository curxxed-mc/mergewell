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

// ---- Hunk and line staging -------------------------------------------------

mod hunks {
    use super::*;
    use crate::hunk_view::{HunkOp, Side};

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    /// A clone (like `repo`) with `base` committed and pushed, then `work`
    /// written over it (`None` deletes the file).
    fn custom_repo(
        scratch: &Scratch,
        base: &[(&str, &[u8])],
        work: &[(&str, Option<&[u8]>)],
    ) -> PathBuf {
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
        for (path, bytes) in base {
            std::fs::write(seed.join(path), bytes).unwrap();
        }
        git(&seed, &["add", "."]);
        git(&seed, &["commit", "-q", "-m", "first"]);
        git(&scratch.0, &["clone", "-q", "seed", "work"]);
        let work_dir = scratch.0.join("work");
        for (k, v) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&work_dir, &["config", k, v]);
        }
        for (path, bytes) in work {
            match bytes {
                Some(b) => std::fs::write(work_dir.join(path), b).unwrap(),
                None => std::fs::remove_file(work_dir.join(path)).unwrap(),
            }
        }
        work_dir
    }

    /// The app on the Changes tab of `workdir`, with `path` selected.
    fn open(scratch: &Scratch, workdir: PathBuf, path: &str) -> App {
        let mut app = app(scratch);
        app.open(workdir, true);
        let _ = app.update(BrowseMsg::TabSelected(Tab::Changes).into());
        let _ = app.update(LocalMsg::SelectChange(path.into()).into());
        app
    }

    fn three_hunk_file() -> Vec<u8> {
        numbered(30)
            .replace("line 2\n", "line 2 edited\n")
            .replace("line 15\n", "line 15 edited\n")
            .replace("line 28\n", "line 28 edited\n")
            .into_bytes()
    }

    /// Clicks the button labelled `label` (the first, if several) and
    /// returns the messages it sent.
    fn click(app: &App, label: &str) -> Vec<Message> {
        let mut sim = iced_test::simulator(app.view());
        sim.click(label)
            .unwrap_or_else(|e| panic!("no {label:?} button: {e:?}"));
        sim.into_messages().collect()
    }

    fn shows(app: &App, label: &str) -> bool {
        iced_test::simulator(app.view()).find(label).is_ok()
    }

    /// Feeds messages to the app; a hunk action runs its job right here
    /// (the app would run it on a background thread) and reports back.
    fn run(app: &mut App, messages: Vec<Message>) {
        for m in messages {
            if let Message::Local(LocalMsg::HunkAction(side, hunk, op)) = m {
                let job = app.hunk_job(side, hunk, op).expect("nothing to act on");
                let result = job.run();
                let _ = app.update(LocalMsg::HunkDone(op, result).into());
            } else {
                let _ = app.update(m);
            }
        }
        assert_eq!(app.error, None);
    }

    fn index_file(workdir: &Path, path: &str) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(workdir)
            .args(["show", &format!(":{path}")])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn stage_then_unstage_a_hunk_shows_and_hides_the_sections() {
        let scratch = Scratch::new("ui-hunk-sections");
        let work = custom_repo(
            &scratch,
            &[("f.txt", numbered(30).as_bytes())],
            &[("f.txt", Some(&three_hunk_file()))],
        );
        let mut app = open(&scratch, work, "f.txt");
        // Only unstaged changes: no section headers.
        assert!(!shows(&app, "Staged") && !shows(&app, "Not staged"));
        assert!(shows(&app, "Stage hunk"));

        let messages = click(&app, "Stage hunk");
        assert!(matches!(
            messages.as_slice(),
            [Message::Local(LocalMsg::HunkAction(
                Side::Unstaged,
                0,
                HunkOp::Stage
            ))]
        ));
        run(&mut app, messages);
        assert!(shows(&app, "Staged") && shows(&app, "Not staged"));
        assert!(shows(&app, "Unstage hunk"));
        assert_eq!(app.notice.as_deref(), Some("Staged 1 hunk of f.txt."));

        let messages = click(&app, "Unstage hunk");
        run(&mut app, messages);
        assert!(!shows(&app, "Staged") && !shows(&app, "Not staged"));
        assert!(!shows(&app, "Unstage hunk"));
    }

    #[test]
    fn pick_two_lines_and_stage_exactly_those() {
        let scratch = Scratch::new("ui-hunk-lines");
        let edited = numbered(10).replace("line 5\n", "line 5\nA\nB\nC\nD\nE\n");
        let work = custom_repo(
            &scratch,
            &[("f.txt", numbered(10).as_bytes())],
            &[("f.txt", Some(edited.as_bytes()))],
        );
        let mut app = open(&scratch, work.clone(), "f.txt");
        // Hunk lines: 3 context, then A..E at 3..=7. Click B, Shift+click C.
        run(
            &mut app,
            vec![LocalMsg::ToggleLine(Side::Unstaged, 0, 4).into()],
        );
        app.modifiers = Modifiers::SHIFT;
        run(
            &mut app,
            vec![LocalMsg::ToggleLine(Side::Unstaged, 0, 5).into()],
        );
        app.modifiers = Modifiers::empty();
        // Context lines can't be picked.
        run(
            &mut app,
            vec![LocalMsg::ToggleLine(Side::Unstaged, 0, 0).into()],
        );
        assert!(shows(&app, "Stage 2 lines") && shows(&app, "Discard 2 lines"));

        let messages = click(&app, "Stage 2 lines");
        run(&mut app, messages);
        assert_eq!(
            index_file(&work, "f.txt"),
            numbered(10).replace("line 5\n", "line 5\nB\nC\n")
        );
        // The pick clears after the action.
        assert!(shows(&app, "Stage hunk") && !shows(&app, "Stage 2 lines"));
    }

    #[test]
    fn discard_a_hunk_then_undo_restores_the_file() {
        let scratch = Scratch::new("ui-hunk-discard");
        let original = three_hunk_file();
        let work = custom_repo(
            &scratch,
            &[("f.txt", numbered(30).as_bytes())],
            &[("f.txt", Some(&original))],
        );
        let mut app = open(&scratch, work.clone(), "f.txt");
        let messages = click(&app, "Discard hunk");
        run(&mut app, messages);
        let now = std::fs::read(work.join("f.txt")).unwrap();
        assert_ne!(now, original);
        assert_eq!(app.undo, Some(crate::Undo::Discard));

        let messages = click(&app, "Undo");
        run(&mut app, messages);
        assert_eq!(std::fs::read(work.join("f.txt")).unwrap(), original);
    }

    #[test]
    fn no_hunk_buttons_for_binary_and_no_line_picks_when_deleted() {
        let scratch = Scratch::new("ui-hunk-binary");
        let work = custom_repo(
            &scratch,
            &[("b.bin", &[0u8, 1, 2]), ("gone.txt", b"a\nb\n")],
            &[("b.bin", Some(&[0u8, 9, 9])), ("gone.txt", None)],
        );
        let mut app = open(&scratch, work, "b.bin");
        assert!(!shows(&app, "Stage hunk") && !shows(&app, "Discard hunk"));
        assert!(shows(&app, "Discard changes"), "file-level actions stay");

        run(
            &mut app,
            vec![LocalMsg::SelectChange("gone.txt".into()).into()],
        );
        assert!(shows(&app, "Deleted file: stage or discard it as a whole."));
        assert!(shows(&app, "Stage hunk"));
        run(
            &mut app,
            vec![LocalMsg::ToggleLine(Side::Unstaged, 0, 0).into()],
        );
        assert!(local(&app).diffs().unwrap().picked.is_none());
    }

    #[test]
    fn hunk_keys_work_and_stay_out_of_the_summary_box() {
        let scratch = Scratch::new("ui-hunk-keys");
        let work = custom_repo(
            &scratch,
            &[("f.txt", numbered(30).as_bytes())],
            &[("f.txt", Some(&three_hunk_file()))],
        );
        let mut app = open(&scratch, work.clone(), "f.txt");
        assert_eq!(local(&app).hunk_focus(), Some((Side::Unstaged, 0)));

        // "]" twice: focus on the third hunk; "[" back to the second.
        press(&mut app, ch("]"), NONE);
        press(&mut app, ch("]"), NONE);
        assert_eq!(local(&app).hunk_focus(), Some((Side::Unstaged, 2)));
        press(&mut app, ch("["), NONE);
        assert_eq!(local(&app).hunk_focus(), Some((Side::Unstaged, 1)));

        // "s" stages the focused hunk (line 15's).
        let pressed = shortcut(&app, ch("s"));
        run(&mut app, pressed);
        assert!(index_file(&work, "f.txt").contains("line 15 edited\n"));
        assert!(!index_file(&work, "f.txt").contains("line 2 edited\n"));

        // Focus the staged hunk and "u" unstages it.
        run(&mut app, vec![LocalMsg::FocusHunk(Side::Staged, 0).into()]);
        let pressed = shortcut(&app, ch("u"));
        run(&mut app, pressed);
        assert!(!index_file(&work, "f.txt").contains("line 15 edited\n"));

        // Typed into the Summary box, "s" is just a letter.
        let mut sim = iced_test::simulator(app.view());
        sim.click(widget::Id::new(COMMIT_SUMMARY)).unwrap();
        let (status, found) = press_in(&mut sim, &app, ch("s"), NONE, Some("s"));
        assert_eq!(status, Status::Captured);
        assert!(found.is_empty(), "{found:?}");
    }

    /// The message a key stands for with nothing focused, without applying
    /// it (so a hunk action can go through `run`).
    fn shortcut(app: &App, key: Key) -> Vec<Message> {
        let mut sim = iced_test::simulator(app.view());
        let (_, found) = press_in(&mut sim, app, key, NONE, None);
        found
    }
}

// ---- CI checks gate merging --------------------------------------------------

mod pr_checks {
    use super::*;
    use crate::PrMsg;
    use crate::prs::{PrAction, PrPanel};
    use mergewell_forge::{Check, CheckState, Checks, MergeMethod, PullRequest};

    fn pr() -> PullRequest {
        PullRequest {
            number: 7,
            title: "Add a thing".into(),
            author: "me".into(),
            source_branch: "thing".into(),
            target_branch: "main".into(),
            from_fork: false,
            draft: false,
            updated: "2026-11-30".into(),
            web_url: "https://example.org/pr/7".into(),
            body: String::new(),
            api_id: String::new(),
            head_sha: "abc".into(),
        }
    }

    fn checks(states: &[CheckState]) -> Checks {
        Checks {
            checks: states
                .iter()
                .enumerate()
                .map(|(i, &state)| Check {
                    name: format!("job {i}"),
                    state,
                    url: Some(format!("https://example.org/ci/{i}")),
                })
                .collect(),
        }
    }

    /// The PR panel with PR #7 open and these check results (`None`: still
    /// loading).
    fn panel(result: Option<Result<Checks, String>>) -> PrPanel {
        let mut panel = PrPanel {
            list: Some(Ok(vec![pr()])),
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash],
            merge_method: Some(MergeMethod::Squash),
            ..PrPanel::default()
        };
        panel.open_pr(pr());
        if let Some(result) = result {
            panel.checks_loaded(7, result.map(|c| (pr(), c)));
        }
        panel
    }

    fn click(panel: &PrPanel, label: &str) -> Vec<Message> {
        let mut sim = iced_test::simulator(panel.view(true, None));
        sim.click(label)
            .unwrap_or_else(|e| panic!("no {label:?} button: {e:?}"));
        sim.into_messages().collect()
    }

    fn shows(panel: &PrPanel, label: &str) -> bool {
        iced_test::simulator(panel.view(true, None))
            .find(label)
            .is_ok()
    }

    fn confirms(messages: &[Message], action: PrAction) -> bool {
        matches!(messages, [Message::Prs(PrMsg::PrConfirm(a))] if *a == action)
    }

    #[test]
    fn merge_waits_for_ci_and_merge_anyway_asks_first() {
        for (result, reason) in [
            (None, "Checking CI…"),
            (
                Some(Ok(checks(&[CheckState::Passed, CheckState::Pending]))),
                "Waiting for 1 check",
            ),
            (
                Some(Ok(checks(&[CheckState::Failed, CheckState::Failed]))),
                "2 checks failed",
            ),
            (
                Some(Err("HTTP 500".to_string())),
                "CI checks couldn't be loaded",
            ),
        ] {
            let mut panel = panel(result);
            assert!(shows(&panel, reason), "{reason}");
            // Merge… is disabled: clicking it sends nothing.
            assert!(click(&panel, "Merge…").is_empty(), "{reason}");
            // Merge anyway… asks first…
            let messages = click(&panel, "Merge anyway…");
            assert!(confirms(&messages, PrAction::MergeAnyway), "{reason}");
            panel.confirm = Some(PrAction::MergeAnyway);
            // …then the confirmation sends the merge.
            let messages = click(&panel, "Merge anyway");
            assert!(
                matches!(
                    messages.as_slice(),
                    [Message::Prs(PrMsg::PrRun(PrAction::MergeAnyway))]
                ),
                "{reason}: {messages:?}"
            );
        }
    }

    #[test]
    fn merge_is_open_when_ci_passed_or_there_is_none() {
        for result in [
            checks(&[CheckState::Passed, CheckState::Skipped]),
            checks(&[]),
            checks(&[CheckState::Skipped]),
        ] {
            let panel = panel(Some(Ok(result.clone())));
            assert!(!shows(&panel, "Merge anyway…"), "{result:?}");
            assert!(
                confirms(&click(&panel, "Merge…"), PrAction::Merge),
                "{result:?}"
            );
        }
        assert!(shows(
            &panel(Some(Ok(checks(&[CheckState::Passed])))),
            "CI passed (1 check)"
        ));
        assert!(shows(
            &panel(Some(Ok(checks(&[])))),
            "No CI checks on this pull request."
        ));
    }

    #[test]
    fn each_check_links_to_its_details() {
        let failed = panel(Some(Ok(checks(&[CheckState::Failed]))));
        assert!(shows(&failed, "job 0") && shows(&failed, "failed"));
        let messages = click(&failed, "Details");
        assert!(
            matches!(messages.as_slice(), [Message::OpenWeb(url)] if url == "https://example.org/ci/0"),
            "{messages:?}"
        );
        assert!(!failed.checks_pending());
        assert!(panel(Some(Ok(checks(&[CheckState::Pending])))).checks_pending());
    }

    #[test]
    fn long_check_lists_say_how_many_more() {
        let many = panel(Some(Ok(checks(&[CheckState::Passed; 11]))));
        assert!(shows(&many, "CI passed (all 11 checks)"));
        assert!(shows(&many, "and 3 more (Open on web for all)"));
    }
}

// ---- Reviewing pull requests -------------------------------------------------

mod pr_review {
    use super::*;
    use crate::PrMsg;
    use crate::prs::{InlineTarget, PrPanel, PrTab};
    use iced::widget::text_editor::{Action, Content, Edit};
    use mergewell_core::{DiffStatus, FileDiff};
    use mergewell_forge::{
        Anchor, Checks, Conversation, Entry, Note, PullRequest, ReviewState, Verdict,
    };

    fn pr(number: u64, sha: &str) -> PullRequest {
        PullRequest {
            number,
            title: "Add a thing".into(),
            author: "me".into(),
            source_branch: "thing".into(),
            target_branch: "main".into(),
            from_fork: false,
            draft: false,
            updated: "2026-11-30".into(),
            web_url: "https://example.org/pr/7".into(),
            body: String::new(),
            api_id: String::new(),
            head_sha: sha.into(),
        }
    }

    fn note(author: &str, body: &str) -> Note {
        Note {
            author: author.into(),
            created: "2026-12-01T10:00:00Z".into(),
            body: body.into(),
        }
    }

    // Not a known language, so diff lines are plain text tests can find.
    fn thread(line: Option<u32>, body: &str) -> Entry {
        Entry::Thread {
            id: format!("t-{body}"),
            anchor: Anchor {
                path: "a.zzz".into(),
                line,
                old_side: false,
            },
            resolved: false,
            notes: vec![note("bob", body), note("ann", "a reply")],
        }
    }

    /// The panel with PR #7 (of #7 and #8) open, its changes and
    /// conversation loaded.
    fn panel() -> PrPanel {
        let mut panel = PrPanel {
            list: Some(Ok(vec![pr(7, "abc"), pr(8, "def")])),
            verdicts: vec![Verdict::Comment, Verdict::Approve, Verdict::RequestChanges],
            ..PrPanel::default()
        };
        panel.open_pr(pr(7, "abc"));
        panel.files_loaded(
            7,
            Ok(vec![FileDiff {
                path: "a.zzz".into(),
                old_path: None,
                status: DiffStatus::Modified,
                additions: 1,
                deletions: 1,
                binary: false,
                patch: Some("@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n".into()),
                too_large: false,
            }]),
        );
        panel.conversation_loaded(
            7,
            Ok(Conversation {
                entries: vec![
                    Entry::Comment(note("ann", "please look")),
                    thread(Some(2), "why shout?"),
                    thread(None, "outdated remark"),
                    Entry::Review {
                        note: note("bob", ""),
                        state: ReviewState::Approved,
                    },
                ],
                truncated: false,
            }),
        );
        panel
    }

    fn tab(panel: &mut PrPanel, tab: PrTab) {
        panel.open.as_mut().unwrap().tab = tab;
    }

    fn write(panel: &mut PrPanel, text: &str) {
        panel.open.as_mut().unwrap().draft = Content::with_text(text);
    }

    fn written(panel: &PrPanel) -> String {
        panel.open.as_ref().unwrap().draft.text().trim().to_string()
    }

    fn click(panel: &PrPanel, label: &str) -> Vec<Message> {
        let mut sim = iced_test::simulator(panel.view(true, None));
        sim.click(label)
            .unwrap_or_else(|e| panic!("no {label:?} button: {e:?}"));
        sim.into_messages().collect()
    }

    fn shows(panel: &PrPanel, label: &str) -> bool {
        iced_test::simulator(panel.view(true, None))
            .find(label)
            .is_ok()
    }

    fn submits(panel: &PrPanel, label: &str, verdict: Verdict) -> bool {
        matches!(
            click(panel, label).as_slice(),
            [Message::Prs(PrMsg::ReviewSubmit(v))] if *v == verdict
        )
    }

    #[test]
    fn threads_show_in_the_diff_and_the_conversation() {
        let mut panel = panel();
        assert!(shows(&panel, "2 threads"));
        assert!(shows(&panel, "why shout?") && shows(&panel, "a reply"));
        // Its line is gone: above the diff instead of lost.
        assert!(shows(&panel, "On lines not in this diff:"));
        assert!(shows(&panel, "outdated remark"));
        assert!(matches!(
            click(&panel, "Conversation (4)").as_slice(),
            [Message::Prs(PrMsg::PrTab(PrTab::Conversation))]
        ));
        tab(&mut panel, PrTab::Conversation);
        assert!(shows(&panel, "please look") && shows(&panel, "a.zzz:2"));
        assert!(matches!(
            click(&panel, "Show in changes").as_slice(),
            [Message::Prs(PrMsg::ShowPrFile(0))]
        ));
    }

    #[test]
    fn only_an_approval_can_go_without_text() {
        let mut panel = panel();
        tab(&mut panel, PrTab::Conversation);
        assert!(click(&panel, "Comment").is_empty());
        assert!(click(&panel, "Request changes").is_empty());
        assert!(submits(&panel, "Approve", Verdict::Approve));
        write(&mut panel, "fix it");
        assert!(submits(&panel, "Comment", Verdict::Comment));
        assert!(submits(&panel, "Request changes", Verdict::RequestChanges));
        // Nothing twice: not while one is being sent.
        panel.open.as_mut().unwrap().sending = true;
        assert!(click(&panel, "Comment").is_empty());
        // GitLab: no Request changes.
        panel.verdicts.pop();
        assert!(!shows(&panel, "Request changes"));
    }

    #[test]
    fn a_push_since_opening_must_be_reloaded_before_reviewing() {
        let mut panel = panel();
        tab(&mut panel, PrTab::Conversation);
        write(&mut panel, "nice");
        panel.checks_loaded(7, Ok((pr(7, "new"), Checks::default())));
        assert!(shows(
            &panel,
            "New commits were pushed since you opened this."
        ));
        assert!(click(&panel, "Approve").is_empty());
        assert!(submits(&panel, "Comment", Verdict::Comment));
        assert!(matches!(
            click(&panel, "Reload").as_slice(),
            [Message::Prs(PrMsg::OpenPr(7))]
        ));
        // Reloading: the new commit, with what was written kept.
        let latest = panel.find(7).cloned().unwrap();
        panel.open_pr(latest);
        tab(&mut panel, PrTab::Conversation);
        assert_eq!(panel.open.as_ref().unwrap().reviewed_sha, "new");
        assert_eq!(written(&panel), "nice");
        assert!(submits(&panel, "Approve", Verdict::Approve));
    }

    #[test]
    fn unsent_text_survives_going_back_and_failing() {
        let mut panel = panel();
        write(&mut panel, "half a thought");
        panel.close_pr();
        panel.open_pr(pr(8, "def"));
        assert_eq!(written(&panel), "");
        panel.open_pr(pr(7, "abc"));
        assert_eq!(written(&panel), "half a thought");
        tab(&mut panel, PrTab::Conversation);
        assert!(!panel.review_sent(7, &Err("HTTP 422: can't approve your own".into())));
        assert!(shows(&panel, "HTTP 422: can't approve your own"));
        assert_eq!(written(&panel), "half a thought");
        assert!(panel.review_sent(7, &Ok(())));
        assert_eq!(written(&panel), "");
    }

    fn inline_text(panel: &mut PrPanel, text: &str) {
        let inline = panel.open.as_mut().unwrap().inline.as_mut().unwrap();
        inline.content = Content::with_text(text);
    }

    fn starts(panel: &mut PrPanel, label: &str) {
        match click(panel, label).as_slice() {
            [Message::Prs(PrMsg::InlineStart(target))] => panel.start_inline(target.clone()),
            other => panic!("{label}: {other:?}"),
        }
    }

    #[test]
    fn comment_on_a_line_and_the_text_follows_to_another() {
        let mut panel = panel();
        // Line numbers are part of the row: "two" is removed line 2.
        starts(&mut panel, "-two");
        let target = panel.open.as_ref().unwrap().inline.as_ref().unwrap();
        assert!(matches!(
            &target.target,
            InlineTarget::Line(l) if l.path == "a.zzz" && l.old == Some(2) && l.new.is_none()
        ));
        assert!(shows(&panel, "Comment on a.zzz:2"));
        assert!(click(&panel, "Send").is_empty(), "nothing written yet");
        inline_text(&mut panel, "why?");
        assert!(matches!(
            click(&panel, "Send").as_slice(),
            [Message::Prs(PrMsg::InlineSubmit)]
        ));
        starts(&mut panel, " one");
        assert!(shows(&panel, "Comment on a.zzz:1"));
        let inline = panel.open.as_ref().unwrap().inline.as_ref().unwrap();
        assert_eq!(inline.content.text().trim(), "why?");
    }

    #[test]
    fn reply_in_a_thread_and_keep_the_text_if_it_fails() {
        let mut panel = panel();
        tab(&mut panel, PrTab::Conversation);
        starts(&mut panel, "Reply");
        assert!(matches!(
            &panel.open.as_ref().unwrap().inline.as_ref().unwrap().target,
            InlineTarget::Thread(id, _) if id == "t-why shout?"
        ));
        inline_text(&mut panel, "because");
        panel
            .open
            .as_mut()
            .unwrap()
            .inline
            .as_mut()
            .unwrap()
            .sending = true;
        assert!(panel.sending());
        assert!(!panel.inline_sent(7, &Err("HTTP 500".into())));
        assert!(shows(&panel, "HTTP 500"));
        // Going back keeps it, in the review box.
        panel.close_pr();
        panel.open_pr(pr(7, "abc"));
        assert_eq!(written(&panel), "because");
    }

    #[test]
    fn threads_without_a_line_cant_be_replied_to_on_forgejo() {
        let mut panel = panel();
        panel.open.as_mut().unwrap().conversation = Some(Ok(Conversation {
            entries: vec![thread(None, "outdated remark")],
            truncated: false,
        }));
        assert!(shows(&panel, "Reply"));
        panel.replies_need_line = true;
        assert!(!shows(&panel, "Reply"));
    }

    #[test]
    fn no_line_comments_on_a_diff_that_has_moved_on() {
        let mut panel = panel();
        starts(&mut panel, "-two");
        inline_text(&mut panel, "why?");
        panel.checks_loaded(7, Ok((pr(7, "new"), Checks::default())));
        assert!(click(&panel, "Send").is_empty());
        assert!(click(&panel, "+TWO").is_empty());
        assert!(!shows(&panel, "Click a line to comment on it."));
        assert!(matches!(
            click(&panel, "Reload").as_slice(),
            [Message::Prs(PrMsg::OpenPr(7))]
        ));
    }

    #[test]
    fn leaving_waits_for_whats_being_sent() {
        let scratch = Scratch::new("ui-pr-leave");
        let mut app = app(&scratch);
        app.prs = panel();
        app.prs.open.as_mut().unwrap().sending = true;
        assert!(click(&app.prs, "← Pull requests").is_empty());
        let _ = app.update(PrMsg::ClosePr.into());
        assert!(app.prs.open.is_some());
        app.prs.review_sent(7, &Ok(()));
        let _ = app.update(PrMsg::ClosePr.into());
        assert!(app.prs.open.is_none());
    }

    #[test]
    fn typing_goes_into_the_review_unless_its_being_sent() {
        let scratch = Scratch::new("ui-pr-review");
        let mut app = app(&scratch);
        app.prs = panel();
        let key = |c| -> Message { PrMsg::ReviewEdit(Action::Edit(Edit::Insert(c))).into() };
        let _ = app.update(key('a'));
        app.prs.open.as_mut().unwrap().sending = true;
        let _ = app.update(key('b'));
        assert_eq!(written(&app.prs), "a");
    }
}

// ---- Diverged pulls and conflicts --------------------------------------------

mod conflicts {
    use super::*;
    use crate::LocalMsg;
    use mergewell_core::{ContinueOutcome, Repository};

    /// An upstream and a clone that have both changed `f`'s second line.
    fn diverged(scratch: &Scratch, commits_here: &[(&str, &str, &str)]) -> PathBuf {
        let up = scratch.0.join("up");
        std::fs::create_dir_all(&up).unwrap();
        git(&up, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&up, &["config", k, v]);
        }
        std::fs::write(up.join("f"), "a\nbase\nc\n").unwrap();
        std::fs::write(up.join("g"), "g\n").unwrap();
        git(&up, &["add", "."]);
        git(&up, &["commit", "-q", "-m", "base"]);
        git(&scratch.0, &["clone", "-q", "up", "me"]);
        let me = scratch.0.join("me");
        for (k, v) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&me, &["config", k, v]);
        }
        std::fs::write(up.join("f"), "a\nINCOMING\nc\n").unwrap();
        git(&up, &["commit", "-qam", "incoming"]);
        for (path, contents, message) in commits_here {
            std::fs::write(me.join(path), contents).unwrap();
            git(&me, &["commit", "-qam", message]);
        }
        git(&me, &["fetch", "-q"]);
        me
    }

    fn open(scratch: &Scratch, me: PathBuf) -> App {
        let mut app = app(scratch);
        app.open(me, true);
        let _ = app.update(BrowseMsg::TabSelected(Tab::Changes).into());
        app
    }

    fn click(app: &App, label: &str) -> Vec<Message> {
        let mut sim = iced_test::simulator(app.view());
        sim.click(label)
            .unwrap_or_else(|e| panic!("no {label:?}: {e:?}"));
        sim.into_messages().collect()
    }

    fn shows(app: &App, label: &str) -> bool {
        iced_test::simulator(app.view()).find(label).is_ok()
    }

    /// Feeds messages to the app; ones that run in the background run
    /// here instead and report back as the app's task would.
    fn run(app: &mut App, messages: Vec<Message>) {
        for m in messages {
            let workdir = match &app.view {
                View::Local(l) => l.workdir.clone(),
                _ => panic!("no repo"),
            };
            let repo = Repository::discover(&workdir).unwrap();
            let followup: Option<Message> = match &m {
                Message::Local(LocalMsg::PullWith(strategy)) => {
                    let _ = app.update(m.clone());
                    Some(
                        LocalMsg::Pulled(repo.pull_with(*strategy).map_err(|e| e.to_string()))
                            .into(),
                    )
                }
                Message::Local(LocalMsg::ContinueOperation) => {
                    let (noun, total) = match &app.view {
                        View::Local(l) => (l.operation_noun(), l.rebasing()),
                        _ => unreachable!(),
                    };
                    let _ = app.update(m.clone());
                    Some(
                        LocalMsg::Continued(
                            repo.continue_operation().map_err(|e| e.to_string()),
                            noun,
                            total,
                            false,
                        )
                        .into(),
                    )
                }
                Message::Local(LocalMsg::AbortOperation) => {
                    let _ = app.update(m.clone());
                    repo.abort_operation().unwrap();
                    Some(LocalMsg::RemoteDone(Ok("Aborted.".into())).into())
                }
                _ => None,
            };
            match followup {
                Some(f) => {
                    let _ = app.update(f);
                }
                None => {
                    let _ = app.update(m);
                }
            }
        }
    }

    /// Clicks the button labelled `label`, then lets the app act on it.
    fn tap(app: &mut App, label: &str) {
        let messages = click(app, label);
        run(app, messages);
    }

    fn head_parents(dir: &Path) -> usize {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["log", "-1", "--format=%P"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .split_whitespace()
            .count()
    }

    #[test]
    fn pull_asks_merge_or_rebase_then_resolve_and_continue() {
        let scratch = Scratch::new("ui-conflict-merge");
        let me = diverged(&scratch, &[("f", "a\nYOURS\nc\n", "yours")]);
        let mut app = open(&scratch, me.clone());
        // Behind and ahead: Push waits, Pull asks.
        assert!(
            click(&app, "Push ↑1").is_empty(),
            "push should wait for a pull"
        );
        tap(&mut app, "Pull ↓1");
        assert!(shows(&app, "Merge") && shows(&app, "Rebase"));

        tap(&mut app, "Merge");
        assert!(shows(&app, "Merging origin/main"));
        assert!(shows(&app, "1 file still has conflicts."));
        assert!(shows(&app, "YOURS") && shows(&app, "INCOMING") && shows(&app, "base"));
        // Not finishable yet, and the file's checkbox won't mark it resolved.
        assert!(click(&app, "Continue merge").is_empty());
        run(
            &mut app,
            vec![LocalMsg::ToggleStage("f".into(), true).into()],
        );
        assert!(
            app.error
                .as_deref()
                .unwrap_or("")
                .contains("still has conflict markers")
        );

        tap(&mut app, "Both, yours first");
        tap(&mut app, "Save resolution");
        assert!(shows(&app, "All conflicts resolved."));
        tap(&mut app, "Continue merge");
        assert_eq!(app.notice.as_deref(), Some("Merge finished."));
        assert!(!shows(&app, "Merging origin/main"));
        assert_eq!(
            std::fs::read_to_string(me.join("f")).unwrap(),
            "a\nYOURS\nINCOMING\nc\n"
        );
        assert_eq!(head_parents(&me), 2);
    }

    #[test]
    fn rebase_labels_your_commit_as_yours_and_reports_dropped_commits() {
        let scratch = Scratch::new("ui-conflict-rebase");
        let me = diverged(
            &scratch,
            &[
                ("f", "a\nYOURS\nc\n", "yours"),
                ("g", "g mine\n", "clean one"),
            ],
        );
        let mut app = open(&scratch, me.clone());
        tap(&mut app, "Pull ↓1");
        tap(&mut app, "Rebase");
        assert!(shows(
            &app,
            "Rebasing onto origin/main: commit 1 of 2, \u{201c}yours\u{201d}"
        ));
        assert!(shows(&app, "Skip this commit"));
        // Taking the incoming side for the whole file empties "yours".
        tap(&mut app, "Use incoming for the whole file");
        tap(&mut app, "Continue rebase");
        assert_eq!(
            app.notice.as_deref(),
            Some("Rebase finished; 1 commit was left out (skipped, or empty after resolving).")
        );
        assert_eq!(
            std::fs::read_to_string(me.join("f")).unwrap(),
            "a\nINCOMING\nc\n"
        );
        assert_eq!(std::fs::read_to_string(me.join("g")).unwrap(), "g mine\n");
        assert_eq!(head_parents(&me), 1);
    }

    #[test]
    fn abort_asks_first_and_restores_everything() {
        let scratch = Scratch::new("ui-conflict-abort");
        let me = diverged(&scratch, &[("f", "a\nYOURS\nc\n", "yours")]);
        let mut app = open(&scratch, me.clone());
        tap(&mut app, "Pull ↓1");
        tap(&mut app, "Merge");
        // Stage all would mark the conflict resolved: it waits.
        assert!(click(&app, "Stage all").is_empty());
        tap(&mut app, "Abort merge");
        assert!(shows(&app, "Abort"));
        tap(&mut app, "Abort");
        assert!(!shows(&app, "Merging origin/main"));
        assert_eq!(
            std::fs::read_to_string(me.join("f")).unwrap(),
            "a\nYOURS\nc\n"
        );
        assert!(matches!(
            Repository::discover(&me).unwrap().continue_operation(),
            Ok(ContinueOutcome::Done)
        ));
    }
}

// ---- History, blame, joining branches ----------------------------------------

mod history {
    use super::*;
    use crate::LocalMsg;
    use crate::history_view::{BranchChoice, HistoryRequest, PAGE, SearchKind};
    use crate::local::{Apply, BranchUi, JoinPreview, read_history};
    use mergewell_core::{ApplyOutcome, PullOutcome, PullStrategy, Repository};

    /// A clone of a GitHub-looking remote on `main`, with a `side` branch.
    fn open(scratch: &Scratch) -> (App, PathBuf) {
        let dir = scratch.0.join("work");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.name", "Ann Author"),
            ("user.email", "1+ann@users.noreply.github.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&dir, &["config", k, v]);
        }
        std::fs::write(dir.join("f.txt"), "one\ntwo\n").unwrap();
        git(&dir, &["add", "."]);
        git(
            &dir,
            &[
                "commit",
                "-q",
                "-m",
                "Base work",
                "-m",
                "Co-authored-by: Bob Builder <bob@example.org>",
            ],
        );
        git(
            &dir,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        git(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&dir, &["switch", "-q", "-c", "side"]);
        std::fs::write(dir.join("s.txt"), "side\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "Side work"]);
        git(&dir, &["switch", "-q", "main"]);
        let mut app = app(scratch);
        app.open(dir.clone(), true);
        let _ = app.update(BrowseMsg::TabSelected(Tab::Commits).into());
        (app, dir)
    }

    fn click(app: &App, label: &str) -> Vec<Message> {
        let mut sim = iced_test::simulator(app.view());
        sim.click(label)
            .unwrap_or_else(|e| panic!("no {label:?}: {e:?}"));
        sim.into_messages().collect()
    }

    fn shows(app: &App, label: &str) -> bool {
        iced_test::simulator(app.view()).find(label).is_ok()
    }

    fn local(app: &App) -> &crate::local::LocalRepo {
        match &app.view {
            View::Local(l) => l,
            _ => panic!("no repo"),
        }
    }

    /// Reads a request as the app's background task would.
    fn answer(app: &mut App, request: HistoryRequest) {
        let repo = Repository::discover(&local(app).workdir).unwrap();
        let found = read_history(&repo, &request, PAGE);
        let _ = app.update(LocalMsg::HistoryLoaded(request, found).into());
    }

    /// Picks the branch to join, and answers what that would do.
    fn pick(app: &mut App, name: &str, strategy: PullStrategy) {
        let _ = app.update(LocalMsg::JoinTarget(name.into()).into());
        let read = JoinPreview::read(&local(app).workdir, name, strategy);
        let _ = app.update(LocalMsg::JoinPreviewed(name.into(), read).into());
    }

    fn open_commit(app: &mut App, rev: &str) {
        let repo = Repository::discover(&local(app).workdir).unwrap();
        let detail = repo.commit_detail(rev).unwrap();
        let sha = detail.sha.clone();
        let _ = app.update(BrowseMsg::ShowCommit(sha.clone()).into());
        let _ = app.update(BrowseMsg::CommitLoaded(sha, Ok(detail)).into());
    }

    #[test]
    fn commits_show_coauthors_emails_and_a_link_once_pushed() {
        let scratch = Scratch::new("ui-commit-people");
        let (mut app, dir) = open(&scratch);
        assert!(shows(&app, "with Bob Builder"));
        assert!(shows(&app, "1+ann@users.noreply.github.com"));
        assert!(matches!(
            click(&app, "Web").as_slice(),
            [Message::OpenWeb(url)] if url.starts_with("https://github.com/o/r/commit/")
        ));
        open_commit(&mut app, "HEAD");
        assert!(shows(&app, "Co-authored by Bob Builder <bob@example.org>"));
        assert!(matches!(
            click(&app, "Open on web").as_slice(),
            [Message::OpenWeb(_)]
        ));
        // Not pushed: there's no page for it.
        open_commit(&mut app, "side");
        assert!(!shows(&app, "Open on web"));
        let _ = app.update(BrowseMsg::CloseCommit.into());
        git(&dir, &["update-ref", "-d", "refs/remotes/origin/main"]);
        let _ = app.update(LocalMsg::Refresh.into());
        assert!(!shows(&app, "Web"));
    }

    #[test]
    fn search_another_branch_then_clear() {
        let scratch = Scratch::new("ui-history-search");
        let (mut app, _) = open(&scratch);
        assert!(!shows(&app, "Side work"));
        let _ = app.update(LocalMsg::HistoryBranch(BranchChoice(Some("side".into()))).into());
        assert!(shows(&app, "Reading history…"));
        let request = local(&app).history().pending().unwrap().clone();
        answer(&mut app, request);
        assert!(shows(&app, "Side work") && shows(&app, "Base work"));

        let _ = app.update(LocalMsg::HistoryKind(SearchKind::Author).into());
        let _ = app.update(LocalMsg::HistoryText("nobody".into()).into());
        let _ = app.update(LocalMsg::HistorySearch.into());
        // An answer to something else is ignored.
        answer(&mut app, HistoryRequest::default());
        assert!(shows(&app, "Side work"));
        let request = local(&app).history().pending().unwrap().clone();
        answer(&mut app, request);
        assert!(shows(&app, "No commits match."));
        let _ = app.update(LocalMsg::HistoryClear.into());
        assert!(shows(&app, "Base work") && !shows(&app, "Side work"));
    }

    #[test]
    fn file_history_and_blame_lead_to_the_commit() {
        let scratch = Scratch::new("ui-blame");
        let (mut app, dir) = open(&scratch);
        let _ = app.update(BrowseMsg::TabSelected(Tab::Files).into());
        let _ = app.update(BrowseMsg::OpenFile("f.txt".into()).into());
        let messages = click(&app, "Blame");
        assert!(matches!(
            messages.as_slice(),
            [Message::Local(LocalMsg::Blame(p))] if p == "f.txt"
        ));
        let _ = app.update(LocalMsg::Blame("f.txt".into()).into());
        // A late answer to an earlier read is ignored, error and all.
        let _ = app.update(LocalMsg::BlameLoaded(0, "f.txt".into(), Err("old".into())).into());
        assert!(shows(&app, "Reading blame…") && app.error.is_none());
        let id = local(&app).browser().blame_id().unwrap();
        let lines = Repository::discover(&dir).unwrap().blame("f.txt").unwrap();
        let sha = lines[0].sha.clone();
        let date = lines[0].date.clone();
        let _ = app.update(LocalMsg::BlameLoaded(id, "f.txt".into(), Ok(lines)).into());
        let messages = click(&app, &format!("{}  {date}  Ann Author", &sha[..7]));
        assert!(matches!(
            messages.as_slice(),
            [Message::Browse(BrowseMsg::ShowCommit(s))] if *s == sha
        ));
        assert!(matches!(
            click(&app, "History").as_slice(),
            [Message::Local(LocalMsg::FileHistory(p))] if p == "f.txt"
        ));
        let _ = app.update(LocalMsg::FileHistory("f.txt".into()).into());
        let request = local(&app).history().pending().unwrap().clone();
        answer(&mut app, request);
        assert!(shows(&app, "History of f.txt") && shows(&app, "Base work"));
    }

    #[test]
    fn cherry_pick_or_revert_asks_first() {
        let scratch = Scratch::new("ui-apply");
        let (mut app, dir) = open(&scratch);
        open_commit(&mut app, "side");
        assert!(!shows(&app, "Revert…"));
        for m in click(&app, "Cherry-pick…") {
            let _ = app.update(m);
        }
        assert!(shows(
            &app,
            "Copy \u{201c}Side work\u{201d} onto main as a new commit?"
        ));
        assert!(matches!(
            click(&app, "Cherry-pick").as_slice(),
            [Message::Local(LocalMsg::ApplyConfirm)]
        ));
        let BranchUi::ConfirmApply { sha, .. } = app.branch_ui.clone() else {
            panic!()
        };
        let _ = app.update(LocalMsg::ApplyConfirm.into());
        let done = Repository::discover(&dir).unwrap().cherry_pick(&sha);
        assert!(matches!(done, Ok(ApplyOutcome::Done)));
        let _ = app
            .update(LocalMsg::Applied(Apply::CherryPick, done.map_err(|e| e.to_string())).into());
        assert_eq!(app.notice.as_deref(), Some("Cherry-picked."));
        open_commit(&mut app, "HEAD");
        assert!(shows(&app, "Revert…") && !shows(&app, "Cherry-pick…"));
    }

    #[test]
    fn merge_and_rebase_say_what_will_happen() {
        let scratch = Scratch::new("ui-join");
        let (mut app, dir) = open(&scratch);
        let _ = app.update(LocalMsg::JoinStart(PullStrategy::Merge).into());
        assert!(shows(&app, "Merge which branch into main?"));
        assert!(click(&app, "Merge").is_empty());
        pick(&mut app, "side", PullStrategy::Merge);
        assert!(shows(&app, "Merge 1 commit from side into main."));
        assert!(matches!(
            click(&app, "Merge").as_slice(),
            [Message::Local(LocalMsg::JoinConfirm)]
        ));
        let _ = app.update(LocalMsg::JoinConfirm.into());
        let done = Repository::discover(&dir)
            .unwrap()
            .join_branch("refs/heads/side", PullStrategy::Merge);
        assert!(matches!(done, Ok(PullOutcome::FastForwarded { .. })));
        let _ = app
            .update(LocalMsg::Joined(PullStrategy::Merge, done.map_err(|e| e.to_string())).into());
        assert_eq!(
            app.notice.as_deref(),
            Some("Moved up to it: nothing needed merging.")
        );
        // Rebasing what's already pushed comes with a warning.
        git(&dir, &["switch", "-q", "-c", "other", "main~1"]);
        std::fs::write(dir.join("o.txt"), "o\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "Other"]);
        git(&dir, &["update-ref", "refs/remotes/origin/other", "HEAD"]);
        let _ = app.update(LocalMsg::Refresh.into());
        let _ = app.update(LocalMsg::JoinStart(PullStrategy::Rebase).into());
        pick(&mut app, "main", PullStrategy::Rebase);
        assert!(shows(&app, "Replay 1 commit of other on top of main."));
        assert!(shows(
            &app,
            "1 of those is already pushed. Rebasing rewrites them, and the remote then only takes a force push, which Mergewell doesn't do."
        ));
    }

    #[test]
    fn rebasing_onto_what_this_branch_already_has_does_nothing() {
        let scratch = Scratch::new("ui-rebase-noop");
        let (mut app, dir) = open(&scratch);
        git(&dir, &["switch", "-q", "side"]);
        git(&dir, &["update-ref", "refs/remotes/origin/side", "HEAD"]);
        let _ = app.update(LocalMsg::Refresh.into());
        let _ = app.update(LocalMsg::JoinStart(PullStrategy::Rebase).into());
        pick(&mut app, "main", PullStrategy::Rebase);
        assert!(shows(&app, "side already has everything on main."));
        assert!(click(&app, "Rebase").is_empty());
        // A late answer about a branch no longer picked is ignored.
        let late = JoinPreview {
            incoming: 9,
            replayed: 9,
            pushed: 9,
        };
        let _ = app.update(LocalMsg::JoinPreviewed("other".into(), Ok(late)).into());
        assert!(shows(&app, "side already has everything on main."));
    }

    #[test]
    fn an_open_commit_follows_the_branch() {
        let scratch = Scratch::new("ui-on-head");
        let (mut app, dir) = open(&scratch);
        open_commit(&mut app, "side");
        assert!(shows(&app, "Cherry-pick…"));
        git(&dir, &["switch", "-q", "side"]);
        let _ = app.update(LocalMsg::Refresh.into());
        assert!(shows(&app, "Revert…") && !shows(&app, "Cherry-pick…"));
    }

    #[test]
    fn show_more_pages_and_a_refresh_keeps_up() {
        let scratch = Scratch::new("ui-history-more");
        let (mut app, dir) = open(&scratch);
        for i in 0..60 {
            let message = format!("Commit {i}");
            git(&dir, &["commit", "-q", "--allow-empty", "-m", &message]);
        }
        let _ = app.update(LocalMsg::Refresh.into());
        assert!(!shows(&app, "Commit 5"));
        let _ = app.update(LocalMsg::HistoryMore.into());
        let request = local(&app).history().pending().unwrap().clone();
        assert_eq!(request.skip, PAGE);
        answer(&mut app, request.clone());
        assert_eq!(local(&app).history().results().unwrap().len(), 61);
        assert!(!shows(&app, "Show more"));
        // The same answer twice doesn't add twice.
        answer(&mut app, request);
        assert_eq!(local(&app).history().results().unwrap().len(), 61);
        // A new commit shows, and the one pushed off the end can be had.
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "Newest"]);
        let _ = app.update(LocalMsg::Refresh.into());
        assert_eq!(
            local(&app).history().results().unwrap()[0].summary,
            "Newest"
        );
        assert!(shows(&app, "Show more"));
        // Another branch starts over.
        git(&dir, &["switch", "-q", "side"]);
        let _ = app.update(LocalMsg::Refresh.into());
        assert!(local(&app).history().results().is_none());
    }

    #[test]
    fn a_deleted_branchs_commits_go() {
        let scratch = Scratch::new("ui-history-gone");
        let (mut app, dir) = open(&scratch);
        let _ = app.update(LocalMsg::HistoryBranch(BranchChoice(Some("side".into()))).into());
        let request = local(&app).history().pending().unwrap().clone();
        answer(&mut app, request);
        git(&dir, &["branch", "-q", "-D", "side"]);
        let _ = app.update(LocalMsg::Refresh.into());
        assert!(!shows(&app, "Side work") && shows(&app, "Base work"));
    }

    #[test]
    fn answers_for_another_repo_are_dropped() {
        let scratch = Scratch::new("ui-other-repo");
        let (mut app, dir) = open(&scratch);
        let before = app.repo;
        let other = scratch.0.join("other");
        git(&scratch.0, &["clone", "-q", "work", "other"]);
        app.open(other, true);
        assert_ne!(app.repo, before);
        let stale = |m: Message| Message::ForRepo(before, Box::new(m));
        let _ = app.update(stale(LocalMsg::CommitSummaryChanged("old".into()).into()));
        assert_eq!(app.commit_summary, "");
        // …except that something didn't get sent.
        let failed = crate::PrMsg::InlineSent(3, Err("HTTP 500".into()));
        let _ = app.update(stale(failed.into()));
        assert!(app.error.as_deref().unwrap_or("").contains("HTTP 500"));
        // Opening another waits for what's running on this one.
        app.busy = Some("Merging…");
        let now = app.repo;
        let _ = app.update(LauncherMsg::OpenRecent(dir).into());
        assert_eq!(app.repo, now);
    }

    #[test]
    fn conflicts_go_to_the_resolver() {
        let scratch = Scratch::new("ui-join-conflict");
        let (mut app, dir) = open(&scratch);
        git(&dir, &["switch", "-q", "side"]);
        std::fs::write(dir.join("f.txt"), "one\nSIDE\n").unwrap();
        git(&dir, &["commit", "-qam", "f on side"]);
        let pick = {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&dir, &["switch", "-q", "main"]);
        std::fs::write(dir.join("f.txt"), "one\nMAIN\n").unwrap();
        git(&dir, &["commit", "-qam", "f on main"]);
        let _ = app.update(LocalMsg::Refresh.into());
        let repo = Repository::discover(&dir).unwrap();
        let done = repo.cherry_pick(&pick).map_err(|e| e.to_string());
        let _ = app.update(LocalMsg::Applied(Apply::CherryPick, done).into());
        assert!(shows(&app, "Cherry-picking a commit") && shows(&app, "Use yours"));
        let done = repo.skip_commit().map_err(|e| e.to_string());
        let _ = app.update(LocalMsg::Continued(done, "cherry-pick", None, true).into());
        assert_eq!(
            app.notice.as_deref(),
            Some("Cherry-pick skipped: nothing was applied.")
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_show_where_they_go_not_whats_there() {
        let scratch = Scratch::new("ui-link");
        let (mut app, dir) = open(&scratch);
        std::fs::write(scratch.0.join("secret"), "TOP SECRET").unwrap();
        std::os::unix::fs::symlink(scratch.0.join("secret"), dir.join("link.zzz")).unwrap();
        let _ = app.update(LocalMsg::Refresh.into());
        let _ = app.update(BrowseMsg::TabSelected(Tab::Files).into());
        let _ = app.update(BrowseMsg::OpenFile("link.zzz".into()).into());
        assert!(!shows(&app, "TOP SECRET"));
        let target = scratch.0.join("secret");
        assert!(shows(&app, &format!("Link to {}", target.display())));
    }

    #[cfg(unix)]
    #[test]
    fn programs_arent_opened_as_if_for_editing() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("ui-editable");
        let (mut app, dir) = open(&scratch);
        std::fs::write(dir.join("x.desktop"), "[Desktop Entry]\n").unwrap();
        std::fs::write(dir.join("x.jar"), b"PK\0\x03").unwrap();
        std::fs::write(dir.join("run"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(dir.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("/bin/sh", dir.join("sh")).unwrap();
        for path in ["x.desktop", "x.jar", "run", "sh"] {
            app.error = None;
            let _ = app.update(LocalMsg::OpenInEditor(path.into()).into());
            assert!(app.error.is_some(), "{path}");
        }
    }

    #[test]
    fn only_web_addresses_are_opened() {
        let scratch = Scratch::new("ui-openweb");
        let mut app = app(&scratch);
        for bad in [
            "file:///etc/passwd",
            "javascript:x",
            "/bin/sh",
            "httpsx://y",
        ] {
            app.error = None;
            let _ = app.update(Message::OpenWeb(bad.into()));
            assert_eq!(app.error, Some(format!("Not a web address: {bad}")));
        }
    }
}
