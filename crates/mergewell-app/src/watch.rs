//! Watches the open repository and tells the app when to refresh.
//!
//! A background thread runs an inotify watcher (via `notify`), batches
//! content-changing events over a short window, drops batches that only touch ignored files
//! or Git internals, and sends one message per relevant batch. The thread
//! stops when the subscription goes away (repo closed or switched).

use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use iced::Subscription;
use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, StreamExt};
use mergewell_core::Repository;
use notify::event::ModifyKind;
use notify::{Event, EventKind, RecursiveMode, Watcher};

use crate::LocalMsg;
use crate::Message;

/// How long to wait for a burst of saves to settle before refreshing.
const DEBOUNCE: Duration = Duration::from_millis(400);

/// Emits [`Message::Local(LocalMsg::FilesChanged)`] whenever relevant files in `workdir` change.
pub fn repo(workdir: PathBuf) -> Subscription<Message> {
    Subscription::run_with(workdir, watch_stream)
}

// `run_with` hands the subscription data back by reference, hence `&PathBuf`.
#[allow(clippy::ptr_arg)]
fn watch_stream(workdir: &PathBuf) -> impl iced::futures::Stream<Item = Message> + use<> {
    let workdir = workdir.clone();
    iced::stream::channel(8, async move |mut output: mpsc::Sender<Message>| {
        let (tx, mut rx) = mpsc::unbounded::<()>();
        std::thread::spawn(move || watch_thread(workdir, tx));
        while rx.next().await.is_some() {
            if output
                .send(Message::Local(LocalMsg::FilesChanged))
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

fn watch_thread(workdir: PathBuf, tx: mpsc::UnboundedSender<()>) {
    let Ok(repo) = Repository::discover(&workdir) else {
        return;
    };
    let (events_tx, events_rx) = std::sync::mpsc::channel::<notify::Result<Event>>();
    let Ok(mut watcher) = notify::recommended_watcher(events_tx) else {
        return;
    };
    if watcher.watch(&workdir, RecursiveMode::Recursive).is_err() {
        return;
    }

    loop {
        // Wake up regularly so the thread ends soon after the app stops
        // listening, even if nothing changes on disk.
        let first = match events_rx.recv_timeout(Duration::from_secs(1)) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => {
                if tx.is_closed() {
                    break;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };

        // Collect the rest of the burst, then decide once.
        let mut paths = Vec::new();
        let mut errored = false;
        let mut take = |event: notify::Result<Event>| match event {
            Ok(event) if is_content_change(&event.kind) => paths.extend(event.paths),
            Ok(_) => {}
            Err(_) => errored = true,
        };
        take(first);
        let deadline = Instant::now() + DEBOUNCE;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events_rx.recv_timeout(left) {
                Ok(event) => take(event),
                Err(_) => break,
            }
        }

        // Folder events don't mean content changed; files inside report
        // their own. (Deleted paths no longer exist, so they're kept.)
        paths.retain(|p| !p.is_dir());
        paths.sort();
        paths.dedup();
        let refresh = errored || (!paths.is_empty() && repo.is_relevant_change(&paths));
        if refresh && tx.unbounded_send(()).is_err() {
            break;
        }
    }
}

/// Writes, creations, renames and deletions. Reads and metadata-only
/// changes (atime) are ignored, so refreshing (which reads files) can't
/// trigger another refresh.
fn is_content_change(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &std::path::Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    /// Waits up to `limit` for a signal from the watcher.
    fn signalled(rx: &mut mpsc::UnboundedReceiver<()>, limit: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if rx.try_recv().is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn signals_real_changes_and_ignores_build_output() {
        let dir = std::env::temp_dir().join(format!("mergewell-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("target")).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();

        let (tx, mut rx) = mpsc::unbounded();
        let workdir = dir.clone();
        std::thread::spawn(move || watch_thread(workdir, tx));
        std::thread::sleep(Duration::from_millis(300)); // let inotify set up

        // Build output in an ignored folder: no refresh.
        for i in 0..20 {
            std::fs::write(dir.join(format!("target/obj{i}.o")), "x").unwrap();
        }
        assert!(!signalled(&mut rx, Duration::from_millis(1500)));

        // Editing a real file: refresh.
        std::fs::write(dir.join("a.txt"), "a\nb\n").unwrap();
        assert!(signalled(&mut rx, Duration::from_secs(3)));

        // Git state changing (e.g. staging from a terminal): refresh.
        git(&dir, &["add", "a.txt"]);
        assert!(signalled(&mut rx, Duration::from_secs(3)));

        // What a refresh does (read-only Git commands) must not trigger
        // another refresh, or the app would loop.
        let repo = Repository::discover(&dir).unwrap();
        repo.status().unwrap();
        repo.list_files().unwrap();
        repo.log(10).unwrap();
        repo.branches().unwrap();
        repo.stashes().unwrap();
        assert!(!signalled(&mut rx, Duration::from_millis(1500)));

        // Dropping the receiver stops the thread (it notices within ~1s).
        drop(rx);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
