//! Against the real `git`: it serves the repositories (through its own
//! `http-backend`) and checks what was made. Everything is in a temporary
//! folder.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use base64::Engine;
use mergewell_model::{DiffStatus, LineKind};

use crate::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Tomas",
            "-c",
            "user.email=tomas@example.com",
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

/// `git http-backend` behind a password, on a port of its own.
fn serve(root: PathBuf) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || answer(&root, stream));
        }
    });
    port
}

fn answer(root: &Path, mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut words = first.split_whitespace();
    let (Some(method), Some(target)) = (words.next(), words.next()) else {
        return;
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (mut length, mut kind, mut auth) = (0, String::new(), String::new());
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().unwrap(),
            "content-type" => kind = value.into(),
            "authorization" => auth = value.into(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let wanted = base64::engine::general_purpose::STANDARD.encode("ines:secret");
    let mut reply = |head: &str, body: &[u8]| {
        let length = body.len();
        let head =
            format!("HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
        // The client may have hung up.
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
    };
    if auth != format!("Basic {wanted}") {
        return reply("401 Unauthorized", b"");
    }
    if let Some(rest) = path.strip_prefix("/old.git") {
        let to = format!("301 Moved\r\nLocation: /shared.git{rest}?{query}");
        return reply(&to, b"");
    }
    if path.starts_with("/denied.git") {
        let head = "403 Forbidden\r\nContent-Type: text/plain";
        return reply(head, b"Permission to denied.git denied to ines.\n");
    }
    if path.starts_with("/page.git") {
        return reply("200 OK\r\nContent-Type: text/html", b"<html>");
    }
    let mut cgi = Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "ines")
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("REQUEST_METHOD", method)
        .env("CONTENT_TYPE", kind)
        .env("CONTENT_LENGTH", length.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    cgi.stdin.take().unwrap().write_all(&body).unwrap();
    let out = cgi.wait_with_output().unwrap().stdout;
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..split]);
    reply(&format!("200 OK\r\n{head}"), &out[split + 4..]);
}

/// A server with one repository, and a second person's clone of it.
struct World {
    root: tempfile::TempDir,
    port: u16,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let at = root.path();
        git(
            at,
            &["init", "-q", "--bare", "-b", "main", "srv/shared.git"],
        );
        git(at, &["init", "-q", "--bare", "-b", "main", "srv/empty.git"]);
        git(at, &["clone", "-q", "srv/shared.git", "tomas"]);
        let world = Self {
            port: serve(at.join("srv")),
            root,
        };
        world.theirs(
            &[("a.txt", "1\n2\n3\n"), ("src/main.rs", "fn main() {}\n")],
            "First",
        );
        world
    }

    fn tomas(&self) -> PathBuf {
        self.root.path().join("tomas")
    }

    /// Tomas commits these files and pushes.
    fn theirs(&self, files: &[(&str, &str)], message: &str) {
        for (path, text) in files {
            let full = self.tomas().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        git(&self.tomas(), &["add", "-A"]);
        git(&self.tomas(), &["commit", "-qm", message]);
        git(&self.tomas(), &["push", "-q", "origin", "HEAD"]);
    }

    fn url(&self, name: &str) -> String {
        format!("http://127.0.0.1:{}/{name}.git", self.port)
    }

    fn credential(&self) -> Option<Credential> {
        Some(Credential {
            host: format!("127.0.0.1:{}", self.port),
            username: "ines".into(),
            token: "secret".into(),
        })
    }

    fn try_clone(&self, name: &str, into: &str) -> Result<LocalRepo> {
        let dir = self.root.path().join(into);
        clone(&self.url(name), &dir, self.credential(), Arc::default())
    }

    fn clone(&self) -> LocalRepo {
        self.try_clone("shared", "phone").unwrap()
    }

    fn pull(&self, repo: &LocalRepo) -> Result<Joined> {
        repo.pull(self.credential(), Arc::default(), None)
    }

    fn merge(&self, repo: &LocalRepo) -> Result<Joined> {
        repo.pull(self.credential(), Arc::default(), Some(&ines()))
    }

    fn push(&self, repo: &LocalRepo) -> Result<()> {
        repo.push(self.credential(), Arc::default())
    }

    fn on_server(&self, what: &str) -> String {
        let dir = self.root.path().join("srv/shared.git");
        git(&dir, &["log", "-1", "--format=%s|%an|%ae", what])
    }
}

fn ines() -> Person {
    Person {
        name: "Ines".into(),
        email: "ines@example.com".into(),
    }
}

fn write(repo: &LocalRepo, path: &str, text: &str) {
    std::fs::write(repo.dir().join(path), text).unwrap();
}

fn text(repo: &LocalRepo, path: &str) -> String {
    std::fs::read_to_string(repo.dir().join(path)).unwrap()
}

fn commit(repo: &LocalRepo, paths: &[&str], message: &str) -> String {
    let paths: Vec<_> = paths.iter().map(|p| p.to_string()).collect();
    repo.commit(&paths, &[], message, "", &ines()).unwrap()
}

fn changed(repo: &LocalRepo) -> Vec<(String, DiffStatus)> {
    let changes = repo.changes().unwrap();
    changes.into_iter().map(|c| (c.path, c.status)).collect()
}

#[test]
fn the_libgit2_that_was_tested() {
    assert_eq!(git2::Version::get().libgit2_version(), (2, 0, 0));
}

#[test]
fn clones_commits_and_pushes() {
    let world = World::new();
    let repo = world.clone();
    assert_eq!(git(repo.dir(), &["status", "--porcelain"]), "");
    assert_eq!(git(repo.dir(), &["fsck", "--no-progress"]), "");
    // The token isn't kept in the clone.
    assert!(!text(&repo, ".git/config").contains("secret"));
    let start = repo.overview().unwrap();
    assert_eq!(start.branch.as_deref(), Some("main"));
    assert_eq!(start.upstream.as_deref(), Some("origin/main"));
    assert_eq!((start.ahead, start.behind), (0, 0));

    repo.save_file("a.txt", "1\n2\n3\n", "1\ntwo\n3\n").unwrap();
    repo.create_file("docs/new.md").unwrap();
    repo.delete_file("src/main.rs").unwrap();
    write(&repo, "later.txt", "not yet\n");
    use DiffStatus::*;
    let expected = [
        ("a.txt", Modified),
        ("docs/new.md", Added),
        ("later.txt", Added),
        ("src/main.rs", Deleted),
    ];
    assert_eq!(changed(&repo), expected.map(|(p, s)| (p.to_string(), s)));
    let diff = &repo.change_diff("a.txt").unwrap()[0];
    assert_eq!((diff.additions, diff.deletions), (1, 1));
    assert_eq!(
        diff.patch.as_deref(),
        Some("@@ -1,3 +1,3 @@\n 1\n-2\n+two\n 3\n")
    );

    let picked = ["a.txt", "docs/new.md", "src/main.rs"].map(String::from);
    let sha = repo
        .commit(&picked, &[], " Edit ", "Why\n", &ines())
        .unwrap();
    assert_eq!(changed(&repo), [("later.txt".to_string(), Added)]);
    assert_eq!(git(repo.dir(), &["status", "--porcelain"]), "?? later.txt");
    assert_eq!(
        git(repo.dir(), &["log", "-1", "--format=%B"]),
        "Edit\n\nWhy"
    );
    assert_eq!(repo.overview().unwrap().ahead, 1);
    let log = repo.log(10).unwrap();
    assert_eq!((log[0].sha.as_str(), log[0].unpushed), (sha.as_str(), true));
    assert!(!log[1].unpushed);
    let detail = repo.commit_detail(&sha).unwrap();
    assert_eq!(
        (detail.summary(), detail.body(), detail.files.len()),
        ("Edit", "Why", 3)
    );

    world.push(&repo).unwrap();
    assert_eq!(world.on_server("main"), "Edit|Ines|ines@example.com");
    assert_eq!(repo.overview().unwrap().ahead, 0);
}

#[test]
fn commits_only_what_was_picked() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "staged\n");
    git(repo.dir(), &["add", "a.txt"]);
    write(&repo, "src/main.rs", "picked\n");
    commit(&repo, &["src/main.rs"], "Pick");
    assert_eq!(
        git(repo.dir(), &["show", "--format=", "--name-only"]),
        "src/main.rs"
    );
    // What another program staged still is.
    assert_eq!(git(repo.dir(), &["status", "--porcelain"]), "M  a.txt");
    assert!(
        repo.commit(&["src/main.rs".into()], &[], "Again", "", &ines())
            .is_err()
    );
    assert!(
        repo.commit(&["a.txt".into()], &[], " ", "", &ines())
            .is_err()
    );
    let nobody = Person {
        name: "Ines".into(),
        email: String::new(),
    };
    assert!(
        repo.commit(&["a.txt".into()], &[], "x", "", &nobody)
            .is_err()
    );
}

#[test]
fn a_folder_can_replace_a_file() {
    let world = World::new();
    let repo = world.clone();
    repo.delete_file("a.txt").unwrap();
    repo.create_file("a.txt/inner").unwrap();
    write(&repo, "a.txt/inner", "x\n");
    commit(&repo, &["a.txt", "a.txt/inner"], "Swap");
    assert_eq!(git(repo.dir(), &["status", "--porcelain"]), "");
    assert_eq!(git(repo.dir(), &["ls-files"]), "a.txt/inner\nsrc/main.rs");
}

#[test]
fn starts_an_empty_repository() {
    let world = World::new();
    let repo = world.try_clone("empty", "phone").unwrap();
    assert!(repo.log(5).unwrap().is_empty());
    assert!(world.push(&repo).is_err());
    repo.create_file("README.md").unwrap();
    write(&repo, "README.md", "# Hi\n");
    commit(&repo, &["README.md"], "Start");
    world.push(&repo).unwrap();
    let now = repo.overview().unwrap();
    assert_eq!(
        (now.upstream.as_deref(), now.ahead),
        (Some("origin/main"), 0)
    );
}

#[test]
fn pull_fast_forwards_and_keeps_edits() {
    let world = World::new();
    let repo = world.clone();
    assert_eq!(world.pull(&repo).unwrap(), Joined::UpToDate);
    world.theirs(&[("a.txt", "theirs\n")], "Second");
    write(&repo, "mine.txt", "mine\n");
    repo.fetch(world.credential(), Arc::default()).unwrap();
    assert_eq!(repo.overview().unwrap().behind, 1);
    assert_eq!(text(&repo, "a.txt"), "1\n2\n3\n");
    assert_eq!(world.pull(&repo).unwrap(), Joined::Updated { commits: 1 });
    assert_eq!(text(&repo, "a.txt"), "theirs\n");
    assert_eq!(git(repo.dir(), &["status", "--porcelain"]), "?? mine.txt");
}

#[test]
fn pull_never_overwrites_edits() {
    let world = World::new();
    let repo = world.clone();
    world.theirs(
        &[("a.txt", "theirs\n"), ("new.txt", "theirs\n"), ("z", "z")],
        "Second",
    );
    write(&repo, "a.txt", "mine\n");
    write(&repo, "new.txt", "mine\n");
    let before = git(repo.dir(), &["rev-parse", "HEAD"]);
    let Err(Error::InTheWay(mut files)) = world.pull(&repo) else {
        panic!("overwrote edits");
    };
    files.sort();
    assert_eq!(files, ["a.txt", "new.txt"]);
    assert_eq!(
        (text(&repo, "a.txt"), text(&repo, "new.txt")),
        ("mine\n".into(), "mine\n".into())
    );
    assert!(!repo.dir().join("z").exists());
    assert_eq!(git(repo.dir(), &["rev-parse", "HEAD"]), before);
}

#[test]
fn an_ignored_file_isnt_overwritten_either() {
    let world = World::new();
    world.theirs(&[(".gitignore", "secret.env\n")], "Ignore");
    let repo = world.clone();
    write(&repo, "secret.env", "mine\n");
    git(&world.tomas(), &["rm", "-q", ".gitignore"]);
    world.theirs(&[("secret.env", "theirs\n")], "Add it after all");
    assert!(matches!(world.pull(&repo), Err(Error::InTheWay(_))));
    assert_eq!(text(&repo, "secret.env"), "mine\n");
}

#[test]
fn both_sides_moved_on() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "mine.txt", "mine\n");
    commit(&repo, &["mine.txt"], "Mine");
    world.theirs(&[("a.txt", "theirs\n")], "Theirs");
    // Pushing never overwrites, whether or not we know about their commit.
    assert!(matches!(world.push(&repo), Err(Error::PullFirst)));
    let mine = git(repo.dir(), &["rev-parse", "HEAD"]);
    assert_eq!(
        world.pull(&repo).unwrap(),
        Joined::Diverged {
            ahead: 1,
            behind: 1
        }
    );
    assert_eq!(git(repo.dir(), &["rev-parse", "HEAD"]), mine);
    assert!(matches!(world.push(&repo), Err(Error::PullFirst)));

    write(&repo, "draft.txt", "draft\n");
    assert_eq!(world.merge(&repo).unwrap(), Joined::Merged { commits: 1 });
    assert_eq!(text(&repo, "a.txt"), "theirs\n");
    assert_eq!(git(repo.dir(), &["status", "--porcelain"]), "?? draft.txt");
    assert_eq!(
        git(repo.dir(), &["rev-list", "--count", "--merges", "HEAD"]),
        "1"
    );
    world.push(&repo).unwrap();
    assert!(
        world
            .on_server("main")
            .starts_with("Merge remote-tracking branch 'origin/main'|Ines")
    );
}

/// A clone where `main` and `side` each changed something, on `main`.
fn two_sides(
    world: &World,
    base: impl Fn(&Path),
    side: impl Fn(&Path),
    main: impl Fn(&Path),
) -> LocalRepo {
    let repo = world.clone();
    let dir = repo.dir();
    let commit = |change: &dyn Fn(&Path), message: &str| {
        change(dir);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", message]);
    };
    commit(&base, "Base");
    git(dir, &["switch", "-qc", "side"]);
    commit(&side, "Side");
    git(dir, &["switch", "-q", "main"]);
    commit(&main, "Main");
    repo
}

fn put(name: &'static str, text: &'static str) -> impl Fn(&Path) {
    move |dir| std::fs::write(dir.join(name), text).unwrap()
}

fn status(repo: &LocalRepo) -> String {
    git(repo.dir(), &["status", "--porcelain"])
}

fn unresolved(repo: &LocalRepo) -> Vec<String> {
    repo.overview().unwrap().merging.unwrap().conflicts
}

#[test]
fn merges_a_branch() {
    let world = World::new();
    let repo = two_sides(
        &world,
        put("b.txt", "b\n"),
        put("side.txt", "s\n"),
        put("b.txt", "main\n"),
    );
    // Uncommitted changes that aren't in the way stay.
    write(&repo, "a.txt", "draft\n");
    assert_eq!(
        repo.merge("side", None).unwrap(),
        Joined::Diverged {
            ahead: 1,
            behind: 1
        }
    );
    assert_eq!(
        repo.merge("side", Some(&ines())).unwrap(),
        Joined::Merged { commits: 1 }
    );
    assert_eq!(status(&repo), " M a.txt");
    assert_eq!(
        git(repo.dir(), &["log", "-1", "--format=%s|%an|%p"])
            .split(' ')
            .count(),
        4,
        "two parents"
    );
    assert_eq!(repo.merge("side", None).unwrap(), Joined::UpToDate);
    repo.discard("a.txt").unwrap();
    repo.switch("side").unwrap();
    assert_eq!(
        repo.merge("main", None).unwrap(),
        Joined::Updated { commits: 2 }
    );
    assert_eq!(status(&repo), "");
    assert!(repo.merge("nowhere", None).is_err());

    git(repo.dir(), &["switch", "-q", "--orphan", "alone"]);
    write(&repo, "x.txt", "x\n");
    commit(&repo, &["x.txt"], "Alone");
    let e = repo.merge("main", Some(&ines())).unwrap_err();
    assert!(e.to_string().contains("no commit in common"), "{e}");
}

#[test]
fn a_pull_stops_at_a_conflict() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "1\nmine\n3\n");
    commit(&repo, &["a.txt"], "Mine");
    world.theirs(&[("a.txt", "1\ntheirs\n3\n"), ("new.txt", "n\n")], "Theirs");
    let before = git(repo.dir(), &["rev-parse", "HEAD"]);

    // Not with other changes around, which stay as they are.
    write(&repo, "draft.txt", "draft\n");
    assert!(matches!(world.merge(&repo), Err(Error::StashFirst)));
    assert_eq!(status(&repo), "?? draft.txt");
    assert_eq!(repo.overview().unwrap().merging, None);
    repo.stash().unwrap();

    assert_eq!(world.merge(&repo).unwrap(), Joined::Conflicts { files: 1 });
    let now = repo.overview().unwrap();
    assert!(!now.unfinished);
    let merging = now.merging.unwrap();
    assert_eq!(merging.incoming, "origin/main");
    assert_eq!(merging.conflicts, ["a.txt"]);
    // Nothing else can happen meanwhile.
    for refused in [
        repo.stash(),
        repo.switch("main"),
        repo.create_branch("x"),
        repo.discard("a.txt"),
        repo.commit(&["a.txt".into()], &[], "x", "", &ines())
            .map(|_| ()),
        repo.merge("main", None).map(|_| ()),
        repo.finish_merge(&ines()).map(|_| ()),
    ] {
        assert!(refused.is_err());
    }
    // Real Git sees an ordinary merge, and it's still there after a restart.
    assert_eq!(status(&repo), "UU a.txt\nA  new.txt");
    let repo = LocalRepo::open(repo.dir()).unwrap();

    let conflict = repo.conflict("a.txt").unwrap();
    assert!(conflict.mine && conflict.incoming && conflict.base);
    let regions = conflict.regions.unwrap();
    let Region::Conflict {
        ours, base, theirs, ..
    } = &regions[1]
    else {
        panic!("{regions:?}");
    };
    assert_eq!(
        (ours.as_str(), base.as_deref(), theirs.as_str()),
        ("mine\n", Some("2\n"), "theirs\n")
    );
    let e = repo.mark_resolved("a.txt").unwrap_err();
    assert!(e.to_string().contains("markers"), "{e}");
    let version = &conflict.version;
    assert!(repo.resolve_picks("a.txt", version, &[]).is_err());
    assert!(repo.resolve_picks("a.txt", "old", &[Pick::Ours]).is_err());
    repo.resolve_picks("a.txt", version, &[Pick::TheirsThenOurs])
        .unwrap();
    assert_eq!(text(&repo, "a.txt"), "1\ntheirs\nmine\n3\n");
    assert!(unresolved(&repo).is_empty());
    assert!(repo.conflict("a.txt").is_err());
    assert_eq!(git(repo.dir(), &["rev-parse", "HEAD"]), before);

    // A last edit to a file of the merge goes in. Another one doesn't.
    write(&repo, "a.txt", "1\nboth\n3\n");
    write(&repo, "other.txt", "o\n");
    repo.finish_merge(&ines()).unwrap();
    assert_eq!(status(&repo), "?? other.txt");
    assert_eq!(repo.overview().unwrap().merging, None);
    assert_eq!(git(repo.dir(), &["show", "HEAD:a.txt"]), "1\nboth\n3");
    assert_eq!(
        git(repo.dir(), &["log", "-1", "--format=%B"]),
        "Merge remote-tracking branch 'origin/main'"
    );
    world.push(&repo).unwrap();
    assert!(world.on_server("main").ends_with("|Ines|ines@example.com"));
}

#[test]
fn cancelling_a_merge_puts_everything_back() {
    let world = World::new();
    let repo = two_sides(
        &world,
        |dir| {
            put("both.txt", "b\n")(dir);
            put("gone.txt", "g\n")(dir);
            put("kept.txt", "k\n")(dir);
        },
        |dir| {
            put("both.txt", "side\n")(dir);
            put("gone.txt", "side\n")(dir);
            std::fs::remove_file(dir.join("kept.txt")).unwrap();
            put("new.txt", "new\n")(dir);
            std::os::unix::fs::symlink("new.txt", dir.join("link")).unwrap();
        },
        |dir| {
            put("both.txt", "main\n")(dir);
            std::fs::remove_file(dir.join("gone.txt")).unwrap();
            put("kept.txt", "main\n")(dir);
        },
    );
    let files = || {
        let mut names: Vec<_> = std::fs::read_dir(repo.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let before = files();
    // Whatever was already resolved, in any way.
    for resolve in [0, 1, 2] {
        assert_eq!(
            repo.merge("side", Some(&ines())).unwrap(),
            Joined::Conflicts { files: 3 }
        );
        assert_eq!(unresolved(&repo), ["both.txt", "gone.txt", "kept.txt"]);
        for path in ["both.txt", "gone.txt", "kept.txt"] {
            match resolve {
                1 => repo.resolve_side(path, Side::Mine).unwrap(),
                2 => repo.resolve_side(path, Side::Incoming).unwrap(),
                _ => {}
            }
        }
        write(&repo, "unrelated.txt", "u\n");
        repo.cancel_merge().unwrap();
        assert_eq!(status(&repo), "?? unrelated.txt");
        std::fs::remove_file(repo.dir().join("unrelated.txt")).unwrap();
        assert_eq!(files(), before);
        assert_eq!(text(&repo, "both.txt"), "main\n");
        assert_eq!(repo.overview().unwrap().merging, None);
    }
    assert!(repo.cancel_merge().is_err());
}

#[test]
fn whole_files_are_resolved_by_side() {
    let world = World::new();
    let repo = two_sides(
        &world,
        |dir| {
            std::fs::write(dir.join("pic"), b"\0base").unwrap();
            put("gone.txt", "g\n")(dir);
            put("kept.txt", "k\n")(dir);
        },
        |dir| {
            std::fs::write(dir.join("pic"), b"\0side").unwrap();
            put("gone.txt", "side\n")(dir);
            std::fs::remove_file(dir.join("kept.txt")).unwrap();
        },
        |dir| {
            std::fs::write(dir.join("pic"), b"\0main").unwrap();
            std::fs::remove_file(dir.join("gone.txt")).unwrap();
            put("kept.txt", "main\n")(dir);
        },
    );
    repo.merge("side", Some(&ines())).unwrap();
    let about = |path| {
        let c = repo.conflict(path).unwrap();
        (c.mine, c.incoming, c.regions.is_some())
    };
    assert_eq!(about("pic"), (true, true, false));
    assert_eq!(about("gone.txt"), (false, true, false));
    assert_eq!(about("kept.txt"), (true, false, false));
    repo.resolve_side("pic", Side::Incoming).unwrap();
    repo.resolve_side("gone.txt", Side::Incoming).unwrap();
    repo.resolve_side("kept.txt", Side::Incoming).unwrap();
    assert_eq!(status(&repo), "A  gone.txt\nD  kept.txt\nM  pic");
    repo.finish_merge(&ines()).unwrap();
    assert_eq!(status(&repo), "");
    assert_eq!(text(&repo, "pic"), "\0side");
    assert_eq!(git(repo.dir(), &["diff", "--stat", "HEAD", "side"]), "");
}

#[test]
fn a_renamed_file_is_one_conflict() {
    let world = World::new();
    let body = |line: &str| {
        let lines: String = (0..20).map(|i| format!("line {i}\n")).collect();
        lines.replace("line 5\n", line)
    };
    let write = move |dir: &Path, name: &str, line: &str| {
        std::fs::write(dir.join(name), body(line)).unwrap();
    };
    let renamed = move |dir: &Path, line: &str| {
        std::fs::remove_file(dir.join("old.txt")).unwrap();
        write(dir, "new.txt", line);
    };
    for mine_renames in [true, false] {
        let world_repo = two_sides(
            &world,
            |dir| write(dir, "old.txt", "base\n"),
            |dir| match mine_renames {
                true => write(dir, "old.txt", "side\n"),
                false => renamed(dir, "side\n"),
            },
            |dir| match mine_renames {
                true => renamed(dir, "main\n"),
                false => write(dir, "old.txt", "main\n"),
            },
        );
        let repo = &world_repo;
        assert_eq!(
            repo.merge("side", Some(&ines())).unwrap(),
            Joined::Conflicts { files: 1 }
        );
        let expected = match mine_renames {
            true => "UU new.txt",
            false => "UU new.txt\nD  old.txt",
        };
        assert_eq!(status(repo), expected);
        let conflict = repo.conflict("new.txt").unwrap();
        repo.resolve_picks("new.txt", &conflict.version, &[Pick::Theirs])
            .unwrap();
        repo.finish_merge(&ines()).unwrap();
        assert_eq!(status(repo), "");
        assert_eq!(text(repo, "new.txt"), {
            let lines: String = (0..20).map(|i| format!("line {i}\n")).collect();
            lines.replace("line 5\n", "side\n")
        });
        std::fs::remove_dir_all(repo.dir()).unwrap();
    }
}

#[test]
fn a_conflict_doesnt_overwrite_an_ignored_file() {
    let world = World::new();
    let repo = two_sides(
        &world,
        put(".gitignore", "secret.env\n"),
        |dir| {
            put(".gitignore", "")(dir);
            put("secret.env", "theirs\n")(dir);
            put("a.txt", "side\n")(dir);
        },
        put("a.txt", "main\n"),
    );
    write(&repo, "secret.env", "mine\n");
    assert!(matches!(
        repo.merge("side", Some(&ines())),
        Err(Error::InTheWay(_))
    ));
    assert_eq!(text(&repo, "secret.env"), "mine\n");
    assert_eq!(text(&repo, "a.txt"), "main\n");
    assert_eq!(status(&repo), "");
    assert_eq!(repo.overview().unwrap().merging, None);
}

#[test]
fn a_merge_edited_by_hand_keeps_its_line_endings() {
    let world = World::new();
    let repo = two_sides(
        &world,
        put("w.txt", "a\r\nb\r\nc\r\n"),
        put("w.txt", "a\r\nside\r\nc\r\n"),
        put("w.txt", "a\r\nmain\r\nc\r\n"),
    );
    repo.merge("side", Some(&ines())).unwrap();
    let Content::Text(seen) = repo.file("w.txt").unwrap() else {
        panic!("not text");
    };
    repo.save_file("w.txt", &seen, "a\nby hand\nc\n").unwrap();
    assert_eq!(repo.conflict("w.txt").unwrap().regions, None);
    repo.mark_resolved("w.txt").unwrap();
    repo.finish_merge(&ines()).unwrap();
    assert_eq!(text(&repo, "w.txt"), "a\r\nby hand\r\nc\r\n");
}

#[test]
fn branches() {
    let world = World::new();
    git(&world.tomas(), &["switch", "-qc", "topic/x"]);
    world.theirs(&[("t.txt", "t\n")], "Topic");
    let repo = world.clone();
    let list = repo.branches().unwrap();
    assert_eq!(
        (list.local, list.remote),
        (vec!["main".into()], vec!["origin/topic/x".into()])
    );

    repo.switch("origin/topic/x").unwrap();
    let now = repo.overview().unwrap();
    assert_eq!(now.branch.as_deref(), Some("topic/x"));
    assert_eq!(now.upstream.as_deref(), Some("origin/topic/x"));
    assert_eq!(text(&repo, "t.txt"), "t\n");
    assert!(repo.branches().unwrap().remote.is_empty());

    // An edit that's in the way keeps us where we are.
    write(&repo, "t.txt", "edited\n");
    assert!(matches!(repo.switch("main"), Err(Error::InTheWay(_))));
    assert_eq!(repo.overview().unwrap().branch.as_deref(), Some("topic/x"));
    repo.discard("t.txt").unwrap();
    repo.switch("main").unwrap();
    assert!(!repo.dir().join("t.txt").exists());

    for bad in ["", "a b", "-x", "a..b", "HEAD", "main"] {
        assert!(repo.create_branch(bad).is_err(), "{bad:?}");
    }
    repo.create_branch("mine").unwrap();
    write(&repo, "m.txt", "m\n");
    commit(&repo, &["m.txt"], "On mine");
    assert_eq!(repo.overview().unwrap().upstream, None);
    repo.switch("main").unwrap();
    assert!(matches!(
        repo.delete_branch("mine", false),
        Err(Error::Unmerged { commits: 1 })
    ));
    assert!(repo.delete_branch("main", true).is_err());
    repo.switch("mine").unwrap();
    world.push(&repo).unwrap();
    assert_eq!(world.on_server("mine"), "On mine|Ines|ines@example.com");
    assert_eq!(
        repo.overview().unwrap().upstream.as_deref(),
        Some("origin/mine")
    );
    repo.switch("main").unwrap();
    // It's on the server now, so nothing is lost.
    repo.delete_branch("mine", false).unwrap();
}

#[test]
fn a_renamed_repository_still_works() {
    let world = World::new();
    let repo = world.try_clone("old", "phone").unwrap();
    write(&repo, "a.txt", "x\n");
    commit(&repo, &["a.txt"], "Through a redirect");
    world.push(&repo).unwrap();
    assert!(world.on_server("main").starts_with("Through a redirect"));
}

#[test]
fn failures_are_explained_and_leave_nothing() {
    let world = World::new();
    let error = |name| world.try_clone(name, "x").err().unwrap().to_string();
    assert!(error("denied").ends_with("Permission to denied.git denied to ines."));
    assert!(error("page").contains("isn't a Git repository"));
    let dir = world.root.path().join("x");
    let url = world.url("shared");
    let signed_out = clone(&url, &dir, None, Arc::default());
    assert!(matches!(
        signed_out,
        Err(Error::Refused {
            signed_in: false,
            ..
        })
    ));
    let mut other_host = world.credential().unwrap();
    other_host.host = "github.com".into();
    // A token is only for its own server.
    let refused = clone(&url, &dir, Some(other_host), Arc::default());
    assert!(matches!(
        refused,
        Err(Error::Refused {
            signed_in: false,
            ..
        })
    ));
    let transfer = Arc::new(Transfer::default());
    transfer.cancel();
    let stopped = clone(&url, &dir, world.credential(), transfer);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert!(matches!(
        clone("/etc", &dir, None, Arc::default()),
        Err(Error::NotHttps)
    ));
    let left: Vec<_> = std::fs::read_dir(world.root.path())
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(left.len(), 2, "{left:?}"); // srv and tomas
}

#[test]
fn edits_stay_inside_the_repository() {
    let world = World::new();
    let outside = world.root.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("token"), "secret").unwrap();
    std::os::unix::fs::symlink(&outside, world.tomas().join("link")).unwrap();
    std::os::unix::fs::symlink(outside.join("token"), world.tomas().join("leaf")).unwrap();
    world.theirs(&[], "Hostile");
    let repo = world.clone();
    for path in [
        "link/token",
        "leaf",
        "../outside/token",
        "/etc/passwd",
        ".git/config",
        ".GIT/config",
        "",
    ] {
        assert!(repo.file(path).is_err(), "{path}");
        assert!(repo.save_file(path, "secret", "x").is_err(), "{path}");
        assert!(repo.create_file(path).is_err(), "{path}");
        assert!(repo.delete_file(path).is_err(), "{path}");
    }
    assert!(repo.folder("link").is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("token")).unwrap(),
        "secret"
    );
    let names: Vec<_> = repo
        .folder("")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["src", "a.txt", "leaf", "link"]);
}

#[test]
fn saving_keeps_line_endings_mode_and_others_edits() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    let repo = world.clone();
    write(&repo, "w.bat", "a\r\nb\r\n");
    let full = repo.dir().join("w.bat");
    std::fs::set_permissions(&full, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(repo.file("w.bat").unwrap(), Content::Text("a\nb\n".into()));
    repo.save_file("w.bat", "a\nb\n", "a\nc\n").unwrap();
    assert_eq!(text(&repo, "w.bat"), "a\r\nc\r\n");
    assert_eq!(
        std::fs::metadata(&full).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(repo.save_file("w.bat", "a\nb\n", "stale").is_err());
    assert_eq!(text(&repo, "w.bat"), "a\r\nc\r\n");
    assert!(repo.create_file("w.bat").is_err());
    write(&repo, "bin", "a\0b");
    assert_eq!(repo.file("bin").unwrap(), Content::Binary);
}

#[test]
fn discards_one_file() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "x");
    write(&repo, "src/main.rs", "x");
    write(&repo, "new", "x");
    repo.discard("a.txt").unwrap();
    repo.discard("new").unwrap();
    assert_eq!(
        changed(&repo),
        [("src/main.rs".to_string(), DiffStatus::Modified)]
    );
    repo.delete_file("a.txt").unwrap();
    repo.discard("a.txt").unwrap();
    assert_eq!(text(&repo, "a.txt"), "1\n2\n3\n");
}

#[test]
fn leaves_another_programs_rebase_and_lfs_alone() {
    let world = World::new();
    world.theirs(&[(".gitattributes", "*.png filter=lfs\n")], "LFS");
    let repo = world.clone();
    write(&repo, "a.png", "image");
    let e = repo
        .commit(&["a.png".into()], &[], "x", "", &ines())
        .unwrap_err();
    assert!(e.to_string().contains("Git LFS"), "{e}");

    git(repo.dir(), &["switch", "-qc", "other"]);
    write(&repo, "a.txt", "other\n");
    git(repo.dir(), &["commit", "-qam", "other"]);
    git(repo.dir(), &["switch", "-q", "main"]);
    write(&repo, "a.txt", "main\n");
    git(repo.dir(), &["commit", "-qam", "main"]);
    let stops = |args: &[&str]| {
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let out = Command::new("git")
            .current_dir(repo.dir())
            .args(who)
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
    };
    stops(&["rebase", "-q", "other"]);
    let now = repo.overview().unwrap();
    assert!(now.unfinished && now.merging.is_none());
    assert!(
        repo.commit(&["a.txt".into()], &[], "x", "", &ines())
            .is_err()
    );
    assert!(repo.switch("other").is_err());
    assert!(world.pull(&repo).is_err());
    assert!(repo.finish_merge(&ines()).is_err());
    assert!(repo.cancel_merge().is_err());
    git(repo.dir(), &["rebase", "--abort"]);

    // Its merge can be finished here.
    stops(&["merge", "-q", "other"]);
    let merging = repo.overview().unwrap().merging.unwrap();
    assert_eq!(merging.incoming, "other");
    assert_eq!(merging.conflicts, ["a.txt"]);
    let conflict = repo.conflict("a.txt").unwrap();
    repo.resolve_picks("a.txt", &conflict.version, &[Pick::Ours])
        .unwrap();
    repo.finish_merge(&ines()).unwrap();
    assert_eq!(
        git(repo.dir(), &["log", "-1", "--format=%B"]),
        "Merge branch 'other'"
    );
    assert_eq!(status(&repo), "?? a.png");
}

#[test]
fn knows_what_deleting_would_lose() {
    let world = World::new();
    let repo = world.clone();
    let risk = |commits, changes, stashes| AtRisk {
        commits,
        changes,
        stashes,
    };
    assert_eq!(repo.at_risk().unwrap(), risk(0, 0, 0));
    repo.create_branch("side").unwrap();
    write(&repo, "a.txt", "x");
    commit(&repo, &["a.txt"], "Side");
    repo.switch("main").unwrap();
    write(&repo, "new", "x");
    assert_eq!(repo.at_risk().unwrap(), risk(1, 1, 0));
    repo.stash().unwrap();
    write(&repo, "new", "y");
    repo.stash().unwrap();
    assert_eq!(repo.at_risk().unwrap(), risk(1, 0, 2));
}

/// The changed lines of a file whose text is in `wanted`, like `+B`.
fn part(repo: &LocalRepo, path: &str, wanted: &[&str]) -> Part {
    let shown = repo.change_diff(path).unwrap().remove(0);
    let lines = shown.lines();
    let lines = lines.iter().enumerate().filter(|(_, line)| {
        let sign = match line.kind {
            LineKind::Added => '+',
            LineKind::Removed => '-',
            _ => return false,
        };
        wanted.contains(&format!("{sign}{}", line.text).as_str())
    });
    Part {
        path: path.into(),
        lines: lines.map(|(i, _)| i).collect(),
        shown: shown.patch.unwrap(),
    }
}

fn commit_part(repo: &LocalRepo, path: &str, wanted: &[&str]) {
    let parts = [part(repo, path, wanted)];
    repo.commit(&[], &parts, "Part", "", &ines()).unwrap();
}

/// A file as the last commit has it, byte for byte.
fn committed(repo: &LocalRepo, path: &str) -> String {
    let out = Command::new("git")
        .current_dir(repo.dir())
        .args(["cat-file", "blob", &format!("HEAD:{path}")])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn commits_and_discards_only_some_lines() {
    let world = World::new();
    let old: String = (1..=30).map(|n| format!("{n}\n")).collect();
    world.theirs(&[("long.txt", &old)], "Long");
    let repo = world.clone();
    let new = old
        .replace("\n3\n", "\nthree\nand more\n")
        .replace("\n15\n", "\n")
        .replace("\n28\n", "\n28\nextra\n");
    write(&repo, "long.txt", &new);
    write(&repo, "a.txt", "1\n2\n3\n4\n");
    // Some of the first change, none of the second, all of the third, along
    // with a whole other file.
    let parts = [part(&repo, "long.txt", &["+and more", "+extra"])];
    repo.commit(&["a.txt".into()], &parts, "Some", "", &ines())
        .unwrap();
    let expected = old
        .replace("\n3\n", "\n3\nand more\n")
        .replace("\n28\n", "\n28\nextra\n");
    assert_eq!(committed(&repo, "long.txt"), expected);
    assert_eq!(committed(&repo, "a.txt"), "1\n2\n3\n4\n");
    // The rest is still there, and Git agrees nothing is staged.
    assert_eq!(text(&repo, "long.txt"), new);
    assert_eq!(git(repo.dir(), &["diff", "--cached"]), "");
    assert_eq!(git(repo.dir(), &["diff", "--name-only"]), "long.txt");

    repo.discard_lines(&part(&repo, "long.txt", &["-15"]))
        .unwrap();
    let rest = new.replace("\n14\n16\n", "\n14\n15\n16\n");
    assert_eq!(text(&repo, "long.txt"), rest);
    commit(&repo, &["long.txt"], "Rest");
    assert_eq!(changed(&repo), []);
    git(repo.dir(), &["fsck", "--strict"]);
}

#[test]
fn parts_of_new_deleted_and_unusual_files() {
    let world = World::new();
    world.theirs(&[("crlf.txt", "a\r\nb\r\n"), ("end.txt", "x\ny")], "Odd");
    let repo = world.clone();

    let name = "ünï côde \"x\".txt";
    write(&repo, name, "1\n2\n3\n");
    commit_part(&repo, name, &["+1", "+3"]);
    assert_eq!(committed(&repo, name), "1\n3\n");
    assert_eq!(text(&repo, name), "1\n2\n3\n");
    repo.discard_lines(&part(&repo, name, &["+2"])).unwrap();
    assert_eq!(text(&repo, name), "1\n3\n");

    // Discarding every line of a new file deletes it.
    write(&repo, "new.txt", "1\n2\n");
    repo.discard_lines(&part(&repo, "new.txt", &["+1", "+2"]))
        .unwrap();
    assert!(!repo.dir().join("new.txt").exists());

    std::fs::remove_file(repo.dir().join("a.txt")).unwrap();
    commit_part(&repo, "a.txt", &["-2"]);
    assert_eq!(committed(&repo, "a.txt"), "1\n3\n");
    assert_eq!(changed(&repo), [("a.txt".into(), DiffStatus::Deleted)]);
    repo.discard_lines(&part(&repo, "a.txt", &["-1"])).unwrap();
    assert_eq!(text(&repo, "a.txt"), "1\n");

    write(&repo, "crlf.txt", "a\r\nB\r\nc\r\n");
    commit_part(&repo, "crlf.txt", &["+c"]);
    assert_eq!(committed(&repo, "crlf.txt"), "a\r\nb\r\nc\r\n");

    // The last line has no line break, before and after.
    write(&repo, "end.txt", "x\nY\nz");
    commit_part(&repo, "end.txt", &["-y", "+Y"]);
    assert_eq!(committed(&repo, "end.txt"), "x\nY\n");
    git(repo.dir(), &["fsck", "--strict"]);
}

#[test]
fn every_choice_of_lines_gives_what_it_shows() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "0\n1\ntwo\n3\nend\n");
    let shown = repo.change_diff("a.txt").unwrap().remove(0);
    let lines = shown.lines();
    let changes: Vec<_> = (0..lines.len())
        .filter(|i| matches!(lines[*i].kind, LineKind::Added | LineKind::Removed))
        .collect();
    let (start, on_disk) = (
        git(repo.dir(), &["rev-parse", "HEAD"]),
        text(&repo, "a.txt"),
    );
    for choice in 1..1 << changes.len() {
        let picked: Vec<_> = (0..changes.len())
            .filter(|bit| choice >> bit & 1 == 1)
            .map(|bit| changes[bit])
            .collect();
        // The file is short enough for the diff to show all of it.
        let expect = |keep: bool| -> String {
            let there = lines
                .iter()
                .enumerate()
                .filter(|(i, line)| match line.kind {
                    LineKind::Context => true,
                    LineKind::Added => picked.contains(i) == keep,
                    LineKind::Removed => picked.contains(i) != keep,
                    _ => false,
                });
            there.map(|(_, line)| format!("{}\n", line.text)).collect()
        };
        let part = Part {
            path: "a.txt".into(),
            shown: shown.patch.clone().unwrap(),
            lines: picked.clone(),
        };
        repo.commit(&[], std::slice::from_ref(&part), "x", "", &ines())
            .unwrap();
        assert_eq!(committed(&repo, "a.txt"), expect(true), "{picked:?}");
        assert_eq!(text(&repo, "a.txt"), on_disk);
        git(repo.dir(), &["reset", "-q", &start]);

        repo.discard_lines(&part).unwrap();
        assert_eq!(text(&repo, "a.txt"), expect(false), "{picked:?}");
        let backup = repo.stashes().unwrap().remove(0);
        repo.restore_stash(&backup.id).unwrap();
        assert_eq!(text(&repo, "a.txt"), on_disk);
    }
    assert_eq!(repo.stashes().unwrap(), []);
}

#[test]
fn lines_picked_from_an_old_diff_are_refused() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "1\ntwo\n3\n");
    let old = part(&repo, "a.txt", &["+two"]);
    write(&repo, "a.txt", "1\ntwo\n3\n4\n");
    let e = repo.discard_lines(&old).unwrap_err().to_string();
    assert!(e.contains("changed since"), "{e}");
    let parts = [old.clone()];
    assert!(repo.commit(&[], &parts, "x", "", &ines()).is_err());
    // It's back in step with the last commit.
    write(&repo, "a.txt", "1\n2\n3\n");
    assert!(repo.discard_lines(&old).is_err());
    assert_eq!(repo.stashes().unwrap(), []);
    assert_eq!(repo.log(9).unwrap().len(), 1);

    std::fs::write(repo.dir().join("a.txt"), b"1\n\xff\n3\n").unwrap();
    let e = repo.discard_lines(&part(&repo, "a.txt", &["-2"]));
    assert!(e.unwrap_err().to_string().contains("UTF-8"));
}

#[test]
fn stashes_and_restores() {
    let world = World::new();
    let repo = world.clone();
    assert!(repo.stash().is_err());
    write(&repo, "a.txt", "1\n2\n3\nmine\n");
    std::fs::create_dir(repo.dir().join("deep")).unwrap();
    write(&repo, "deep/new.txt", "new\n");
    std::fs::remove_file(repo.dir().join("src/main.rs")).unwrap();
    let before = changed(&repo);
    repo.stash().unwrap();
    assert_eq!(changed(&repo), []);
    assert_eq!(repo.overview().unwrap().stashes, 1);

    let stash = repo.stashes().unwrap().remove(0);
    assert_eq!(stash.branch.as_deref(), Some("main"));
    assert_eq!((stash.label.as_str(), stash.discarded), ("", false));
    assert_eq!(
        git(repo.dir(), &["stash", "list", "--format=%gs"]),
        "On main: mergewell: main"
    );
    let files = repo.stash_diff(&stash.id).unwrap();
    let files: Vec<_> = files.iter().map(|f| (f.path.clone(), f.status)).collect();
    assert_eq!(files, before);

    // Other changes stay, and so does what was pulled in the meantime.
    world.theirs(&[("a.txt", "0\n1\n2\n3\n")], "Top");
    world.pull(&repo).unwrap();
    write(&repo, "other.txt", "x");
    repo.restore_stash(&stash.id).unwrap();
    assert_eq!(text(&repo, "a.txt"), "0\n1\n2\n3\nmine\n");
    assert_eq!(text(&repo, "deep/new.txt"), "new\n");
    assert!(!repo.dir().join("src/main.rs").exists());
    assert_eq!(changed(&repo).len(), 4);
    assert_eq!(repo.stashes().unwrap(), []);
    assert!(repo.restore_stash(&stash.id).is_err());
}

#[test]
fn a_stash_that_doesnt_fit_changes_nothing() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "stashed\n");
    write(&repo, "new.txt", "stashed\n");
    repo.stash().unwrap();
    let id = repo.stashes().unwrap().remove(0).id;

    for (path, name) in [("a.txt", "new.txt"), ("new.txt", "a.txt")] {
        write(&repo, path, "edited since\n");
        let was = std::fs::read_to_string(repo.dir().join(name)).ok();
        match repo.restore_stash(&id) {
            Err(Error::InTheWay(files)) => assert_eq!(files, [path]),
            other => panic!("{other:?}"),
        }
        assert_eq!(text(&repo, path), "edited since\n");
        assert_eq!(std::fs::read_to_string(repo.dir().join(name)).ok(), was);
        repo.discard(path).unwrap();
    }
    write(&repo, "a.txt", "committed\n");
    commit(&repo, &["a.txt"], "Same line");
    assert!(repo.restore_stash(&id).is_err());
    assert_eq!(changed(&repo), []);
    assert_eq!(repo.stashes().unwrap().len(), 3);
    repo.drop_stash(&id).unwrap();
    assert!(repo.stashes().unwrap().iter().all(|s| s.discarded));
}

#[test]
fn switching_can_stash_first() {
    let world = World::new();
    let repo = world.clone();
    repo.create_branch("other").unwrap();
    write(&repo, "a.txt", "other\n");
    commit(&repo, &["a.txt"], "Other");
    write(&repo, "a.txt", "unfinished\n");
    assert!(matches!(repo.switch("main"), Err(Error::InTheWay(_))));
    assert!(repo.stash_and_switch("nowhere").is_err());
    assert_eq!(text(&repo, "a.txt"), "unfinished\n");
    assert_eq!(repo.stashes().unwrap(), []);
    repo.stash_and_switch("main").unwrap();
    assert_eq!(text(&repo, "a.txt"), "1\n2\n3\n");
    let stash = repo.stashes().unwrap().remove(0);
    assert_eq!(stash.branch.as_deref(), Some("other"));
    repo.switch("other").unwrap();
    repo.restore_stash(&stash.id).unwrap();
    assert_eq!(text(&repo, "a.txt"), "unfinished\n");
}

#[test]
fn what_was_discarded_can_come_back() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "mine\n");
    write(&repo, "new.txt", "new\n");
    std::fs::remove_file(repo.dir().join("src/main.rs")).unwrap();
    let before = changed(&repo);
    for path in ["a.txt", "new.txt", "src/main.rs"] {
        repo.discard(path).unwrap();
    }
    assert_eq!(changed(&repo), []);
    let stashes = repo.stashes().unwrap();
    assert!(stashes.iter().all(|s| s.discarded));
    assert_eq!(stashes[2].label, "a.txt");

    write(&repo, "a.txt", "edited since\n");
    assert!(repo.restore_stash(&stashes[2].id).is_err());
    assert_eq!(text(&repo, "a.txt"), "edited since\n");
    write(&repo, "a.txt", "1\n2\n3\n");
    for stash in stashes {
        repo.restore_stash(&stash.id).unwrap();
    }
    assert_eq!(changed(&repo), before);
    assert_eq!(text(&repo, "a.txt"), "mine\n");

    // Before the first commit too.
    let repo = world.try_clone("empty", "fresh").unwrap();
    write(&repo, "first.txt", "x\n");
    repo.discard("first.txt").unwrap();
    let id = repo.stashes().unwrap().remove(0).id;
    repo.restore_stash(&id).unwrap();
    assert_eq!(text(&repo, "first.txt"), "x\n");
}

#[test]
fn amends_the_last_commit() {
    let world = World::new();
    let repo = world.clone();
    let amend = |paths: &[&str], parts: &[Part], message: &str| {
        let paths: Vec<_> = paths.iter().map(|p| p.to_string()).collect();
        repo.amend(&paths, parts, message, "Why\n", &ines())
    };
    // The last one is Tomas's, from the server.
    assert_eq!(repo.overview().unwrap().amendable, None);
    let e = amend(&[], &[], "x").unwrap_err().to_string();
    assert!(e.contains("already on the server"), "{e}");
    assert!(repo.undo_commit().is_err());

    write(&repo, "a.txt", "1\n2\n3\n4\n");
    git(
        repo.dir(),
        &["commit", "-qam", "Fuor", "--date=2020-01-02T03:04:05+0100"],
    );
    let first = git(repo.dir(), &["rev-parse", "HEAD"]);
    write(&repo, "a.txt", "1\n2\n3\n4\n5\n6\n");
    write(&repo, "new.txt", "new\n");
    write(&repo, "other.txt", "left out\n");
    let part = part(&repo, "a.txt", &["+5"]);
    amend(&["new.txt"], &[part], " Four ").unwrap();
    assert_eq!(
        git(repo.dir(), &["log", "-1", "--format=%B|%an|%aI|%cn|%P"]),
        format!(
            "Four\n\nWhy\n|Tomas|2020-01-02T03:04:05+01:00|Ines|{}",
            git(repo.dir(), &["rev-parse", "origin/main"])
        )
    );
    assert_ne!(git(repo.dir(), &["rev-parse", "HEAD"]), first);
    assert_eq!(committed(&repo, "a.txt"), "1\n2\n3\n4\n5\n");
    assert_eq!(committed(&repo, "new.txt"), "new\n");
    let left = [
        ("a.txt".into(), DiffStatus::Modified),
        ("other.txt".into(), DiffStatus::Added),
    ];
    assert_eq!(changed(&repo), left);
    let overview = repo.overview().unwrap();
    let said = overview.amendable.unwrap();
    assert_eq!((&*said.summary, &*said.description), ("Four", "Why"));
    assert_eq!(overview.ahead, 1);

    // Only the message, and never down to nothing.
    amend(&[], &[], "Quatre").unwrap();
    assert_eq!(changed(&repo), left);
    write(&repo, "a.txt", "1\n2\n3\n");
    std::fs::remove_file(repo.dir().join("new.txt")).unwrap();
    let e = amend(&["a.txt", "new.txt"], &[], "x").unwrap_err();
    assert!(e.to_string().contains("Undo it"), "{e}");
    assert_eq!(repo.log(1).unwrap()[0].summary, "Quatre");

    world.push(&repo).unwrap();
    assert!(amend(&[], &[], "x").is_err());
    git(repo.dir(), &["fsck", "--strict"]);
}

#[test]
fn undoes_the_last_commit() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "mine\n");
    write(&repo, "new.txt", "new\n");
    std::fs::remove_file(repo.dir().join("src/main.rs")).unwrap();
    let before = changed(&repo);
    let paths: Vec<_> = before.iter().map(|(path, _)| path.clone()).collect();
    repo.commit(&paths, &[], "Mine", "Because", &ines())
        .unwrap();
    write(&repo, "a.txt", "mine\nand more\n");
    assert!(repo.overview().unwrap().undoable);
    let said = repo.undo_commit().unwrap();
    assert_eq!((&*said.summary, &*said.description), ("Mine", "Because"));
    assert_eq!(changed(&repo), before);
    assert_eq!(text(&repo, "a.txt"), "mine\nand more\n");
    assert!(!repo.overview().unwrap().undoable);

    // Everything still works on what came back: leaving some of it out,
    // stashing and discarding.
    commit_part(&repo, "a.txt", &["-1", "+mine"]);
    assert_eq!(committed(&repo, "a.txt"), "2\n3\nmine\n");
    assert_eq!(changed(&repo), before);
    repo.undo_commit().unwrap();
    repo.stash().unwrap();
    assert_eq!(changed(&repo), []);
    let id = repo.stashes().unwrap().remove(0).id;
    repo.restore_stash(&id).unwrap();
    assert_eq!(changed(&repo), before);
    for path in &paths {
        repo.discard(path).unwrap();
    }
    assert_eq!(changed(&repo), []);

    // Not a merge, and not the very first commit.
    write(&repo, "mine.txt", "x");
    commit(&repo, &["mine.txt"], "Mine");
    world.theirs(&[("b.txt", "x")], "Theirs");
    world.merge(&repo).unwrap();
    assert!(!repo.overview().unwrap().undoable);
    assert!(repo.undo_commit().is_err());
    let repo = world.try_clone("empty", "fresh").unwrap();
    assert!(repo.undo_commit().is_err());
    write(&repo, "a.txt", "x");
    commit(&repo, &["a.txt"], "First");
    assert!(repo.undo_commit().is_err());
    repo.amend(&[], &[], "Very first", "", &ines()).unwrap();
    assert_eq!(repo.log(9).unwrap()[0].summary, "Very first");
}

/// Git itself, which the desktop app uses, can restore these stashes.
#[test]
fn git_can_use_the_stashes() {
    let world = World::new();
    let repo = world.clone();
    write(&repo, "a.txt", "mine\n");
    write(&repo, "new.txt", "new\n");
    repo.stash().unwrap();
    git(repo.dir(), &["stash", "pop", "-q"]);
    assert_eq!(text(&repo, "a.txt"), "mine\n");
    assert_eq!(text(&repo, "new.txt"), "new\n");
    repo.discard("a.txt").unwrap();
    git(repo.dir(), &["stash", "pop", "-q"]);
    assert_eq!(text(&repo, "a.txt"), "mine\n");
    // And the other way around.
    git(repo.dir(), &["stash", "push", "-qu", "-m", "By hand"]);
    let stash = repo.stashes().unwrap().remove(0);
    assert_eq!(stash.label, "By hand");
    repo.restore_stash(&stash.id).unwrap();
    assert_eq!(text(&repo, "a.txt"), "mine\n");
    assert_eq!(text(&repo, "new.txt"), "new\n");
}

/// Pushes to the repository in `MERGEWELL_TEST_PUSH_URL` (a throwaway one!)
/// as `MERGEWELL_TEST_PUSH_USER`, with `MERGEWELL_TEST_PUSH_TOKEN`.
#[test]
#[ignore = "pushes to a real server"]
fn pushes_to_a_real_server() {
    let var = |name: &str| std::env::var(format!("MERGEWELL_TEST_PUSH_{name}")).unwrap();
    let url = var("URL");
    let credential = Some(Credential {
        host: host_of(&url).unwrap().into(),
        username: var("USER"),
        token: var("TOKEN"),
    });
    let root = tempfile::tempdir().unwrap();
    let get = |name| {
        clone(
            &url,
            &root.path().join(name),
            credential.clone(),
            Arc::default(),
        )
    };
    let ours = get("ours").unwrap();
    let theirs = get("theirs").unwrap();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let push = |repo: &LocalRepo| repo.push(credential.clone(), Arc::default());

    let (one, two) = (format!("one-{now}"), format!("two-{now}"));
    write(&ours, &one, "1\n");
    commit(&ours, &[&one], "One");
    push(&ours).unwrap();
    write(&theirs, &two, "2\n");
    commit(&theirs, &[&two], "Two");
    assert!(matches!(push(&theirs), Err(Error::PullFirst)));
    let merged = theirs.pull(credential.clone(), Arc::default(), Some(&ines()));
    assert!(matches!(
        merged.unwrap(),
        Joined::Merged { .. } | Joined::Updated { .. }
    ));
    push(&theirs).unwrap();
    ours.pull(credential.clone(), Arc::default(), None).unwrap();
    assert_eq!(text(&ours, &two), "2\n");
    ours.create_branch(&format!("topic-{now}")).unwrap();
    push(&ours).unwrap();
    assert_eq!(ours.overview().unwrap().ahead, 0);
    assert_eq!(git(ours.dir(), &["fsck", "--no-progress"]), "");
}
