use std::path::{Path, PathBuf};
use std::process::Command;

use mergewell_core::{ChangeKind, Repository};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("mergewell-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = Self(dir);
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn git(&self, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(&self.0)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn write(&self, path: &str, contents: &str) {
        let full = self.0.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, contents).unwrap();
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reads_branch_remote_and_status() {
    let t = TempRepo::new("status");
    t.write("tracked.txt", "one\n");
    t.git(&["add", "."]);
    t.git(&["commit", "-q", "-m", "init"]);
    t.git(&["remote", "add", "origin", "git@codeberg.org:me/repo.git"]);

    t.write("tracked.txt", "two\n");
    t.write("src/new.rs", "fn main() {}\n");
    t.write("staged.txt", "hi\n");
    t.git(&["add", "staged.txt"]);

    // Discover from a subdirectory to check upward search.
    let repo = Repository::discover(t.path().join("src")).unwrap();
    assert_eq!(
        repo.workdir().canonicalize().unwrap(),
        t.path().canonicalize().unwrap()
    );
    assert_eq!(repo.current_branch().as_deref(), Some("main"));

    let remote = repo.primary_remote().unwrap();
    assert_eq!(remote.name, "origin");
    assert_eq!(remote.url, "git@codeberg.org:me/repo.git");

    let files = repo.list_files().unwrap();
    assert_eq!(files, ["src/new.rs", "staged.txt", "tracked.txt"]);
    let log = repo.log(10).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(
        (log[0].summary.as_str(), log[0].author.as_str()),
        ("init", "Test")
    );
    assert_eq!(log[0].sha.len(), 40);
    assert_eq!(log[0].date.len(), 10);

    let detail = repo.commit_detail(&log[0].sha).unwrap();
    assert_eq!(detail.summary(), "init");
    assert!(detail.parents.is_empty());
    assert_eq!(detail.files.len(), 1);
    assert_eq!(detail.files[0].path, "tracked.txt");
    assert_eq!(detail.files[0].status, mergewell_core::DiffStatus::Added);
    assert_eq!(detail.files[0].additions, 1);

    let mut changes = repo.status().unwrap();
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    let summary: Vec<_> = changes
        .iter()
        .map(|c| (c.path.as_str(), c.staged, c.unstaged))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("src/new.rs", None, Some(ChangeKind::Untracked)),
            ("staged.txt", Some(ChangeKind::Added), None),
            ("tracked.txt", None, Some(ChangeKind::Modified)),
        ]
    );
}

#[test]
fn errors_outside_a_repository() {
    let dir = std::env::temp_dir().join(format!("mergewell-test-norepo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // GIT_CEILING_DIRECTORIES isn't honoured by every discovery path, so only
    // assert when the temp dir isn't itself inside a repository.
    if Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(["rev-parse"])
        .output()
        .unwrap()
        .status
        .success()
    {
        return;
    }
    assert!(Repository::discover(&dir).is_err());
    let _ = std::fs::remove_dir(&dir);
}

fn git_in(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

#[test]
fn clone_fetch_and_pull_from_a_remote() {
    use mergewell_core::{PullOutcome, clone_repository};

    // A "remote" with one commit.
    let origin = TempRepo::new("origin");
    origin.write("README.md", "v1\n");
    origin.git(&["add", "."]);
    origin.git(&["commit", "-q", "-m", "v1"]);

    // Clone it the way the app does.
    let base = std::env::temp_dir().join(format!("mergewell-test-clones-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dest = base.join("local");
    let origin_url = origin.path().to_string_lossy().to_string();
    let local = clone_repository(&origin_url, &dest).unwrap();
    assert_eq!(local.current_branch().as_deref(), Some("main"));

    let up = local.upstream_status().unwrap();
    assert_eq!(
        (up.upstream.as_str(), up.ahead, up.behind),
        ("origin/main", 0, 0)
    );
    assert_eq!(local.pull().unwrap(), PullOutcome::UpToDate);

    // Two new commits land on the remote.
    for v in ["v2", "v3"] {
        origin.write("README.md", &format!("{v}\n"));
        origin.git(&["commit", "-q", "-am", v]);
    }

    // Fetch sees them without touching the working tree.
    local.fetch().unwrap();
    let up = local.upstream_status().unwrap();
    assert_eq!((up.ahead, up.behind), (0, 2));
    assert_eq!(
        std::fs::read_to_string(dest.join("README.md")).unwrap(),
        "v1\n"
    );

    // Pull fast-forwards.
    assert_eq!(
        local.pull().unwrap(),
        PullOutcome::FastForwarded { commits: 2 }
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("README.md")).unwrap(),
        "v3\n"
    );
    assert_eq!(local.upstream_status().unwrap().behind, 0);

    // A local commit shows as ahead.
    git_in(&dest, &["config", "user.name", "Test"]);
    git_in(&dest, &["config", "user.email", "test@example.com"]);
    git_in(&dest, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dest.join("local.txt"), "x\n").unwrap();
    git_in(&dest, &["add", "."]);
    git_in(&dest, &["commit", "-q", "-m", "local"]);
    assert_eq!(local.upstream_status().unwrap().ahead, 1);

    // Diverged history: pull refuses instead of merging.
    origin.write("README.md", "v4\n");
    origin.git(&["commit", "-q", "-am", "v4"]);
    assert!(local.pull().is_err());

    let _ = std::fs::remove_dir_all(&base);
}

/// Clones the real public switchboard repo from GitHub. Needs network:
/// `cargo test -p mergewell-core -- --ignored`
#[test]
#[ignore]
fn clone_and_pull_public_github_repo() {
    use mergewell_core::{PullOutcome, clone_repository, normalize_clone_url, repo_name_from_url};

    let url = normalize_clone_url("github.com/curxxed-mc/switchboard");
    let base = std::env::temp_dir().join(format!("mergewell-test-gh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dest = base.join(repo_name_from_url(&url).unwrap());

    let repo = clone_repository(&url, &dest).unwrap();
    let up = repo.upstream_status().unwrap();
    assert_eq!((up.ahead, up.behind), (0, 0));
    repo.fetch().unwrap();
    assert_eq!(repo.pull().unwrap(), PullOutcome::UpToDate);
    assert!(repo.status().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn stage_commit_and_push() {
    use mergewell_core::{DiffStatus, clone_repository};

    // A bare "remote" seeded with one commit.
    let seed = TempRepo::new("push-seed");
    seed.write("README.md", "v1\n");
    seed.git(&["add", "."]);
    seed.git(&["commit", "-q", "-m", "v1"]);
    let base = std::env::temp_dir().join(format!("mergewell-test-push-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let bare = base.join("remote.git");
    git_in(
        &base,
        &[
            "clone",
            "-q",
            "--bare",
            &seed.path().to_string_lossy(),
            "remote.git",
        ],
    );

    let dest = base.join("work");
    let repo = clone_repository(&bare.to_string_lossy(), &dest).unwrap();
    git_in(&dest, &["config", "user.name", "Test"]);
    git_in(&dest, &["config", "user.email", "test@example.com"]);
    git_in(&dest, &["config", "commit.gpgsign", "false"]);

    // An edit and a new file.
    std::fs::write(dest.join("README.md"), "v1\nmore\n").unwrap();
    std::fs::write(dest.join("new.txt"), "a\nb\n").unwrap();
    let changes = repo.status().unwrap();
    assert_eq!(changes.len(), 2);

    // Diffs of uncommitted work.
    let readme = changes.iter().find(|c| c.path == "README.md").unwrap();
    let d = repo.working_diff(readme).unwrap().unwrap();
    assert_eq!((d.additions, d.deletions), (1, 0));
    let new = changes.iter().find(|c| c.path == "new.txt").unwrap();
    let d = repo.working_diff(new).unwrap().unwrap();
    assert_eq!((d.status, d.additions), (DiffStatus::Added, 2));

    // Stage one file, then unstage it again.
    repo.stage(&[readme]).unwrap();
    let staged: Vec<_> = repo
        .status()
        .unwrap()
        .into_iter()
        .filter(|c| c.staged.is_some())
        .map(|c| c.path)
        .collect();
    assert_eq!(staged, ["README.md"]);
    repo.unstage(&[readme]).unwrap();
    assert!(repo.status().unwrap().iter().all(|c| c.staged.is_none()));

    // Stage everything and commit with a description.
    repo.stage_all().unwrap();
    let sha = repo.commit("Add notes", "Longer\nexplanation").unwrap();
    assert_eq!(sha.len(), 40);
    assert!(repo.status().unwrap().is_empty());
    let detail = repo.commit_detail(&sha).unwrap();
    assert_eq!(detail.summary(), "Add notes");
    assert_eq!(detail.body(), "Longer\nexplanation");
    assert_eq!(repo.upstream_status().unwrap().ahead, 1);

    // Push it.
    repo.push().unwrap();
    assert_eq!(repo.upstream_status().unwrap().ahead, 0);

    // A new branch without an upstream gets one on first push.
    git_in(&dest, &["switch", "-q", "-c", "feature"]);
    assert!(repo.upstream_status().is_none());
    std::fs::write(dest.join("f.txt"), "f\n").unwrap();
    repo.stage_all().unwrap();
    repo.commit("Feature", "").unwrap();
    repo.push().unwrap();
    let up = repo.upstream_status().unwrap();
    assert_eq!((up.upstream.as_str(), up.ahead), ("origin/feature", 0));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn staging_in_a_repo_without_commits() {
    let t = TempRepo::new("fresh");
    t.write("a.txt", "a\n");
    let repo = Repository::discover(t.path()).unwrap();
    assert!(!repo.has_commits());
    let changes = repo.status().unwrap();
    repo.stage(&[&changes[0]]).unwrap();
    assert!(repo.status().unwrap()[0].staged.is_some());
    repo.unstage(&[&changes[0]]).unwrap();
    assert!(repo.status().unwrap()[0].staged.is_none());
    repo.stage_all().unwrap();
    repo.commit("First", "").unwrap();
    assert!(repo.has_commits());
}
