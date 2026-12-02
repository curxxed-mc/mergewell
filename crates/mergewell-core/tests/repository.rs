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
    let d = repo.unstaged_diff(readme).unwrap().unwrap().file;
    assert_eq!((d.additions, d.deletions), (1, 0));
    let new = changes.iter().find(|c| c.path == "new.txt").unwrap();
    let d = repo.unstaged_diff(new).unwrap().unwrap().file;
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

/// A clone of a bare remote with `main` and `feature` on the remote.
fn branchy_clone(tag: &str) -> (PathBuf, Repository) {
    let seed = TempRepo::new(&format!("{tag}-seed"));
    seed.write("a.txt", "a\n");
    seed.git(&["add", "."]);
    seed.git(&["commit", "-q", "-m", "a"]);
    seed.git(&["switch", "-q", "-c", "feature"]);
    seed.write("f.txt", "f\n");
    seed.git(&["add", "."]);
    seed.git(&["commit", "-q", "-m", "f"]);
    seed.git(&["switch", "-q", "main"]);

    let base = std::env::temp_dir().join(format!("mergewell-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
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
    let repo = mergewell_core::clone_repository(&base.join("remote.git").to_string_lossy(), &dest)
        .unwrap();
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git_in(&dest, &["config", k, v]);
    }
    (base, repo)
}

#[test]
fn lists_switches_creates_renames_and_deletes_branches() {
    use mergewell_core::SwitchMode;
    let (base, repo) = branchy_clone("branches");
    let dest = repo.workdir().to_path_buf();

    let b = repo.branches().unwrap();
    assert_eq!(b.current().unwrap().name, "main");
    assert_eq!(
        b.current().unwrap().upstream.as_deref(),
        Some("origin/main")
    );
    assert_eq!(b.remote_only, ["feature"]);
    assert_eq!(b.default.as_deref(), Some("main"));

    // Remote-only branch: switching creates a tracking branch.
    repo.switch_branch("feature", SwitchMode::BringChanges)
        .unwrap();
    assert!(dest.join("f.txt").exists());
    let b = repo.branches().unwrap();
    assert_eq!(b.current().unwrap().name, "feature");
    assert_eq!(
        b.current().unwrap().upstream.as_deref(),
        Some("origin/feature")
    );
    assert!(b.remote_only.is_empty());

    // Name validation.
    assert!(repo.validate_new_branch_name("").is_err());
    assert!(repo.validate_new_branch_name("has space").is_err());
    assert!(repo.validate_new_branch_name("a..b").is_err());
    assert!(repo.validate_new_branch_name("main").is_err());
    assert!(repo.validate_new_branch_name("fix/thing-2").is_ok());

    // Create (changes come along), commit, then rename.
    std::fs::write(dest.join("wip.txt"), "wip\n").unwrap();
    repo.create_branch("fix/thing").unwrap();
    assert_eq!(repo.current_branch().as_deref(), Some("fix/thing"));
    assert!(dest.join("wip.txt").exists());
    repo.stage_all().unwrap();
    repo.commit("wip", "").unwrap();
    repo.rename_current_branch("fix/better-name").unwrap();
    assert_eq!(repo.current_branch().as_deref(), Some("fix/better-name"));

    // Unmerged work is counted; deleting the current branch is refused.
    assert_eq!(repo.unmerged_commits("fix/better-name", "main").unwrap(), 2);
    assert!(repo.delete_branch("fix/better-name").is_err());
    repo.switch_branch("main", SwitchMode::BringChanges)
        .unwrap();
    // feature is pushed, so nothing would be lost.
    assert_eq!(repo.unmerged_commits("feature", "main").unwrap(), 0);
    repo.delete_branch("fix/better-name").unwrap();
    assert!(!repo.branches().unwrap().exists("fix/better-name"));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn stashing_when_switching_and_restoring() {
    use mergewell_core::SwitchMode;
    let (base, repo) = branchy_clone("stash");
    let dest = repo.workdir().to_path_buf();
    repo.switch_branch("feature", SwitchMode::BringChanges)
        .unwrap();
    repo.switch_branch("main", SwitchMode::BringChanges)
        .unwrap();

    // Uncommitted edit + new file on main.
    std::fs::write(dest.join("a.txt"), "a\nedited\n").unwrap();
    std::fs::write(dest.join("new.txt"), "new\n").unwrap();

    // Stash and switch: feature gets a clean tree.
    repo.switch_branch("feature", SwitchMode::StashChanges)
        .unwrap();
    assert_eq!(repo.current_branch().as_deref(), Some("feature"));
    assert!(repo.status().unwrap().is_empty());
    assert!(!dest.join("new.txt").exists());
    let stashes = repo.stashes().unwrap();
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].branch.as_deref(), Some("main"));

    // Back on main, restore them.
    repo.switch_branch("main", SwitchMode::BringChanges)
        .unwrap();
    repo.restore_stash(stashes[0].index).unwrap();
    assert_eq!(
        std::fs::read_to_string(dest.join("a.txt")).unwrap(),
        "a\nedited\n"
    );
    assert!(dest.join("new.txt").exists());
    assert!(repo.stashes().unwrap().is_empty());

    // Bringing conflicting changes fails, and nothing is lost.
    std::fs::write(dest.join("f.txt"), "conflict\n").unwrap(); // untracked on main, tracked on feature
    assert!(
        repo.switch_branch("feature", SwitchMode::BringChanges)
            .is_err()
    );
    assert_eq!(repo.current_branch().as_deref(), Some("main"));
    // Stashing first makes the same switch work.
    repo.switch_branch("feature", SwitchMode::StashChanges)
        .unwrap();
    assert_eq!(repo.current_branch().as_deref(), Some("feature"));

    // Manual stash + drop.
    std::fs::write(dest.join("f.txt"), "f\nchanged\n").unwrap();
    repo.stash_changes().unwrap();
    let s = repo.stashes().unwrap();
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].branch.as_deref(), Some("feature"));
    repo.drop_stash(s[0].index).unwrap();
    assert_eq!(repo.stashes().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn deletes_branch_on_remote_and_shows_stash_contents() {
    use mergewell_core::{DiffStatus, SwitchMode};
    let (base, repo) = branchy_clone("remote-delete");
    let dest = repo.workdir().to_path_buf();

    // feature tracks origin/feature.
    repo.switch_branch("feature", SwitchMode::BringChanges)
        .unwrap();
    assert_eq!(
        repo.upstream_of("feature"),
        Some(("origin".to_string(), "feature".to_string()))
    );
    assert_eq!(repo.upstream_of("nope"), None);
    // Pushed, so safe locally, but its commit isn't on main.
    repo.switch_branch("main", SwitchMode::BringChanges)
        .unwrap();
    assert_eq!(repo.unmerged_commits("feature", "main").unwrap(), 0);
    assert_eq!(repo.commits_not_on("feature", "main").unwrap(), 1);

    repo.delete_remote_branch("feature").unwrap();
    repo.delete_branch("feature").unwrap();
    repo.fetch().unwrap();
    let b = repo.branches().unwrap();
    assert!(!b.exists("feature"));
    assert!(
        b.remote_only.is_empty(),
        "still on remote: {:?}",
        b.remote_only
    );

    // Stash contents: an edit and a new file.
    std::fs::write(dest.join("a.txt"), "a\nmore\n").unwrap();
    std::fs::write(dest.join("brand-new.txt"), "x\ny\n").unwrap();
    repo.stash_changes().unwrap();
    let files = repo.stash_diff(0).unwrap();
    let summary: Vec<_> = files
        .iter()
        .map(|f| (f.path.as_str(), f.status, f.additions))
        .collect();
    assert!(
        summary.contains(&("a.txt", DiffStatus::Modified, 1)),
        "{summary:?}"
    );
    assert!(
        summary.contains(&("brand-new.txt", DiffStatus::Added, 2)),
        "{summary:?}"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn decides_which_file_changes_matter() {
    let t = TempRepo::new("relevant");
    t.write(".gitignore", "target/\n*.log\n");
    t.write("src/lib.rs", "x\n");
    t.git(&["add", "."]);
    t.git(&["commit", "-q", "-m", "init"]);
    let repo = Repository::discover(t.path()).unwrap();
    let root = repo.workdir().to_path_buf();
    let git = root.join(".git");

    assert!(repo.is_relevant_change(&[root.join("src/lib.rs")]));
    assert!(repo.is_relevant_change(&[root.join("new-file.txt")]));
    assert!(!repo.is_relevant_change(&[root.join("target/debug/app"), root.join("x.log")]));
    // One relevant path in a noisy batch is enough.
    assert!(repo.is_relevant_change(&[root.join("target/a"), root.join("src/lib.rs")]));
    // Git state that matters vs internal churn.
    assert!(repo.is_relevant_change(&[git.join("HEAD")]));
    assert!(repo.is_relevant_change(&[git.join("index")]));
    assert!(repo.is_relevant_change(&[git.join("refs/heads/main")]));
    assert!(!repo.is_relevant_change(&[git.join("objects/ab/cdef")]));
    assert!(!repo.is_relevant_change(&[git.join("index.lock")]));
    assert!(!repo.is_relevant_change(&[]));
}

#[test]
fn checks_out_pull_request_refs() {
    use mergewell_core::SwitchMode;
    let (base, repo) = branchy_clone("pr-checkout");
    let remote = base.join("remote.git");
    let dest = repo.workdir().to_path_buf();

    // Simulate a forge's PR ref on the remote, pointing at a commit that
    // isn't on any branch (like a PR from a fork).
    let pr_work = TempRepo::new("pr-author");
    pr_work.git(&["fetch", "-q", &remote.to_string_lossy(), "main"]);
    pr_work.git(&["switch", "-q", "-c", "work", "FETCH_HEAD"]);
    pr_work.write("pr.txt", "from the PR\n");
    pr_work.git(&["add", "."]);
    pr_work.git(&["commit", "-q", "-m", "PR change"]);
    pr_work.git(&[
        "push",
        "-q",
        &remote.to_string_lossy(),
        "HEAD:refs/pull/7/head",
    ]);

    repo.checkout_pull_request("refs/pull/7/head", "pr/7", SwitchMode::BringChanges)
        .unwrap();
    assert_eq!(repo.current_branch().as_deref(), Some("pr/7"));
    assert!(dest.join("pr.txt").exists());

    // The author pushes again; checking out while on the branch updates it.
    pr_work.write("pr.txt", "from the PR\nupdated\n");
    pr_work.git(&["commit", "-q", "-am", "PR update"]);
    pr_work.git(&[
        "push",
        "-q",
        &remote.to_string_lossy(),
        "HEAD:refs/pull/7/head",
    ]);
    repo.checkout_pull_request("refs/pull/7/head", "pr/7", SwitchMode::BringChanges)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dest.join("pr.txt")).unwrap(),
        "from the PR\nupdated\n"
    );

    // From another branch with uncommitted work, stashing first.
    repo.switch_branch("main", SwitchMode::BringChanges)
        .unwrap();
    std::fs::write(dest.join("a.txt"), "a\nlocal edit\n").unwrap();
    repo.checkout_pull_request("refs/pull/7/head", "pr/7", SwitchMode::StashChanges)
        .unwrap();
    assert_eq!(repo.current_branch().as_deref(), Some("pr/7"));
    assert_eq!(repo.stashes().unwrap().len(), 1);

    // A missing PR fails cleanly.
    assert!(
        repo.checkout_pull_request("refs/pull/999/head", "pr/999", SwitchMode::BringChanges)
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn discards_with_a_backup_and_brings_it_back() {
    let t = TempRepo::new("discard");
    t.write("keep.txt", "keep\n");
    t.write("edit.txt", "v1\n");
    t.git(&["add", "."]);
    t.git(&["commit", "-q", "-m", "base"]);
    let repo = Repository::discover(t.path()).unwrap();

    // An edit, a staged edit, a new file, and one change to keep.
    t.write("edit.txt", "v2\n");
    t.write("keep.txt", "keep 2\n");
    t.write("new.txt", "new\n");
    t.git(&["add", "keep.txt"]);
    let changes = repo.status().unwrap();
    let edit = changes.iter().find(|c| c.path == "edit.txt").unwrap();
    let new = changes.iter().find(|c| c.path == "new.txt").unwrap();
    repo.discard(&[edit, new]).unwrap();

    let left: Vec<_> = repo.status().unwrap().into_iter().map(|c| c.path).collect();
    assert_eq!(left, ["keep.txt"]);
    assert_eq!(
        std::fs::read_to_string(t.path().join("edit.txt")).unwrap(),
        "v1\n"
    );
    assert!(!t.path().join("new.txt").exists());

    // The backup is a stash marked as discarded, not an ordinary one.
    let stashes = repo.stashes().unwrap();
    assert_eq!(stashes.len(), 1);
    assert!(stashes[0].discarded);
    assert_eq!(stashes[0].message, "Discarded: edit.txt, new.txt");
    repo.stash_changes().unwrap();
    assert!(!repo.stashes().unwrap()[0].discarded);
    repo.restore_stash(0).unwrap();

    // Undo finds the discard backup even with another stash on top.
    repo.undo_discard().unwrap();
    assert_eq!(
        std::fs::read_to_string(t.path().join("edit.txt")).unwrap(),
        "v2\n"
    );
    assert_eq!(
        std::fs::read_to_string(t.path().join("new.txt")).unwrap(),
        "new\n"
    );
    assert_eq!(
        std::fs::read_to_string(t.path().join("keep.txt")).unwrap(),
        "keep 2\n"
    );
    assert!(repo.stashes().unwrap().is_empty());
    assert!(repo.undo_discard().is_err());
}

#[test]
fn amends_and_undoes_unpushed_commits_only() {
    use mergewell_core::clone_repository;

    let seed = TempRepo::new("amend-seed");
    seed.write("a.txt", "a\n");
    seed.git(&["add", "."]);
    seed.git(&["commit", "-q", "-m", "first"]);
    let base = std::env::temp_dir().join(format!("mergewell-test-amend-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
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
    let repo = clone_repository(&base.join("remote.git").to_string_lossy(), &dest).unwrap();
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git_in(&dest, &["config", k, v]);
    }

    // The cloned commit is on the remote: hands off. It's also the first.
    assert!(repo.head_is_pushed());
    assert!(repo.undo_last_commit().is_err());

    // A local commit can be amended (message and contents) and undone.
    std::fs::write(dest.join("b.txt"), "b\n").unwrap();
    repo.stage_all().unwrap();
    repo.commit("Add b", "").unwrap();
    assert!(!repo.head_is_pushed());
    std::fs::write(dest.join("c.txt"), "c\n").unwrap();
    repo.stage_all().unwrap();
    let sha = repo.amend("Add b and c", "Both files").unwrap();
    assert_eq!(
        repo.last_commit_message().unwrap(),
        ("Add b and c".to_string(), "Both files".to_string())
    );
    let detail = repo.commit_detail(&sha).unwrap();
    assert_eq!(detail.files.len(), 2);
    assert_eq!(repo.upstream_status().unwrap().ahead, 1);

    let (summary, body) = repo.undo_last_commit().unwrap();
    assert_eq!(
        (summary.as_str(), body.as_str()),
        ("Add b and c", "Both files")
    );
    assert_eq!(repo.upstream_status().unwrap().ahead, 0);
    // Its changes are back, staged.
    let staged: Vec<_> = repo
        .status()
        .unwrap()
        .into_iter()
        .filter(|c| c.staged.is_some())
        .map(|c| c.path)
        .collect();
    assert_eq!(staged, ["b.txt", "c.txt"]);

    // Once pushed, a commit can't be undone.
    repo.commit("Add b and c", "").unwrap();
    repo.push().unwrap();
    assert!(repo.head_is_pushed());
    assert!(repo.undo_last_commit().is_err());

    let _ = std::fs::remove_dir_all(&base);
}

// ---- Hunk and line staging -------------------------------------------------

mod hunks {
    use super::TempRepo;
    use mergewell_core::{ChangeKind, FileChange, Repository, Selection, WorkingDiff};
    use std::collections::BTreeSet;
    use std::process::Command;

    fn change(repo: &Repository, path: &str) -> FileChange {
        repo.status()
            .unwrap()
            .into_iter()
            .find(|c| c.path == path)
            .unwrap_or_else(|| panic!("{path} has no changes"))
    }

    fn unstaged(repo: &Repository, path: &str) -> Option<WorkingDiff> {
        repo.unstaged_diff(&change(repo, path)).unwrap()
    }

    fn staged(repo: &Repository, path: &str) -> Option<WorkingDiff> {
        let c = repo
            .status()
            .unwrap()
            .into_iter()
            .find(|c| c.path == path)?;
        repo.staged_diff(&c).unwrap()
    }

    /// Lines of the hunks, as "+text" / "-text" (context left out).
    fn changes(diff: &Option<WorkingDiff>) -> Vec<String> {
        let Some(patch) = diff.as_ref().and_then(|d| d.patch.as_ref()) else {
            return Vec::new();
        };
        patch
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.is_change())
            .map(|l| {
                let sign = if l.kind == mergewell_core::LineKind::Added {
                    '+'
                } else {
                    '-'
                };
                format!("{sign}{}", l.text)
            })
            .collect()
    }

    fn git_out(t: &TempRepo, args: &[&str]) -> Vec<u8> {
        let out = Command::new("git")
            .arg("-C")
            .arg(t.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn index_file(t: &TempRepo, path: &str) -> String {
        String::from_utf8(git_out(t, &["show", &format!(":{path}")])).unwrap()
    }

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    fn lines(list: &[usize]) -> BTreeSet<usize> {
        list.iter().copied().collect()
    }

    /// Indexes of the changed lines in hunk `h`, in order.
    fn change_indexes(diff: &WorkingDiff, h: usize) -> Vec<usize> {
        let hunk = &diff.patch.as_ref().unwrap().hunks[h];
        (0..hunk.lines.len())
            .filter(|&i| hunk.lines[i].is_change())
            .collect()
    }

    fn committed(name: &str, path: &str, contents: &str) -> (TempRepo, Repository) {
        let t = TempRepo::new(name);
        t.write(path, contents);
        t.git(&["add", "."]);
        t.git(&["commit", "-q", "-m", "base"]);
        let repo = Repository::discover(t.path()).unwrap();
        (t, repo)
    }

    /// Edits lines 2, 15 and 28 of 30: three separate hunks.
    fn three_hunks(t: &TempRepo) {
        let text = numbered(30)
            .replace("line 2\n", "line 2 edited\n")
            .replace("line 15\n", "line 15 edited\n")
            .replace("line 28\n", "line 28 edited\n");
        t.write("f.txt", &text);
    }

    // 1.
    #[test]
    fn stages_and_unstages_one_of_three_hunks() {
        let (t, repo) = committed("hunk-one-of-three", "f.txt", &numbered(30));
        three_hunks(&t);
        let diff = unstaged(&repo, "f.txt").unwrap();
        assert_eq!(diff.patch.as_ref().unwrap().hunks.len(), 3);
        let c = change(&repo, "f.txt");
        assert!(
            repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![1]))
                .unwrap()
        );

        assert_eq!(
            changes(&staged(&repo, "f.txt")),
            ["-line 15", "+line 15 edited"]
        );
        assert_eq!(
            unstaged(&repo, "f.txt").unwrap().patch.unwrap().hunks.len(),
            2
        );

        let s = staged(&repo, "f.txt").unwrap();
        let c = change(&repo, "f.txt");
        assert!(
            repo.unstage_hunks(&c, s.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
                .unwrap()
        );
        assert!(staged(&repo, "f.txt").is_none());
        assert_eq!(
            unstaged(&repo, "f.txt").unwrap().patch.unwrap().hunks.len(),
            3
        );
    }

    // 2.
    #[test]
    fn partly_staged_file_shows_each_side() {
        let (t, repo) = committed("hunk-partly", "f.txt", &numbered(30));
        three_hunks(&t);
        let diff = unstaged(&repo, "f.txt").unwrap();
        let c = change(&repo, "f.txt");
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        // Edit right next to the staged change.
        let text = std::fs::read_to_string(t.path().join("f.txt")).unwrap();
        t.write("f.txt", &text.replace("line 3\n", "line 3 edited\n"));

        assert_eq!(
            changes(&staged(&repo, "f.txt")),
            ["-line 2", "+line 2 edited"]
        );
        assert_eq!(
            changes(&unstaged(&repo, "f.txt")),
            [
                "-line 3",
                "+line 3 edited",
                "-line 15",
                "+line 15 edited",
                "-line 28",
                "+line 28 edited"
            ]
        );
        assert!(index_file(&t, "f.txt").contains("line 2 edited\nline 3\n"));
    }

    // 3.
    #[test]
    fn stages_single_lines() {
        let (t, repo) = committed("hunk-lines", "f.txt", &numbered(10));
        let text = numbered(10).replace("line 5\n", "line 5\nA\nB\nC\nD\nE\n");
        t.write("f.txt", &text);
        let diff = unstaged(&repo, "f.txt").unwrap();
        let picks = change_indexes(&diff, 0);
        // B and D.
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&[picks[1], picks[3]]),
        };
        let c = change(&repo, "f.txt");
        assert!(
            repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &sel)
                .unwrap()
        );
        assert_eq!(
            index_file(&t, "f.txt"),
            numbered(10).replace("line 5\n", "line 5\nB\nD\n")
        );
        assert_eq!(changes(&unstaged(&repo, "f.txt")), ["+A", "+C", "+E"]);

        // A mixed hunk: stage only the removed line.
        let (t, repo) = committed("hunk-mixed", "g.txt", &numbered(10));
        t.write("g.txt", &numbered(10).replace("line 4\n", "four\nmore\n"));
        let diff = unstaged(&repo, "g.txt").unwrap();
        assert_eq!(changes(&Some(diff.clone())), ["-line 4", "+four", "+more"]);
        let removed = change_indexes(&diff, 0)[0];
        let c = change(&repo, "g.txt");
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&[removed]),
        };
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &sel)
            .unwrap();
        assert_eq!(
            index_file(&t, "g.txt"),
            numbered(10).replace("line 4\n", "")
        );
    }

    // 4.
    #[test]
    fn new_file_lines_stage_and_fully_unstage_to_untracked() {
        let (t, repo) = committed("hunk-new", "keep.txt", "keep\n");
        t.write("new.txt", "one\ntwo\nthree\n");
        let diff = unstaged(&repo, "new.txt").unwrap();
        let picks = change_indexes(&diff, 0);
        let c = change(&repo, "new.txt");
        assert_eq!(c.unstaged, Some(ChangeKind::Untracked));
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&[picks[0], picks[2]]),
        };
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &sel)
            .unwrap();
        assert_eq!(index_file(&t, "new.txt"), "one\nthree\n");
        assert_eq!(changes(&unstaged(&repo, "new.txt")), ["+two"]);

        // Unstage part, then the rest: untracked again, not an empty file.
        let s = staged(&repo, "new.txt").unwrap();
        let first = change_indexes(&s, 0)[0];
        let c = change(&repo, "new.txt");
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&[first]),
        };
        repo.unstage_hunks(&c, s.patch.as_ref().unwrap(), &sel)
            .unwrap();
        assert_eq!(index_file(&t, "new.txt"), "three\n");
        let s = staged(&repo, "new.txt").unwrap();
        let c = change(&repo, "new.txt");
        repo.unstage_hunks(&c, s.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        let c = change(&repo, "new.txt");
        assert_eq!((c.staged, c.unstaged), (None, Some(ChangeKind::Untracked)));
        assert_eq!(
            std::fs::read_to_string(t.path().join("new.txt")).unwrap(),
            "one\ntwo\nthree\n"
        );
    }

    // 5.
    #[test]
    fn deleted_file_stages_as_a_whole_hunk() {
        let (t, repo) = committed("hunk-deleted", "gone.txt", "a\nb\n");
        std::fs::remove_file(t.path().join("gone.txt")).unwrap();
        let diff = unstaged(&repo, "gone.txt").unwrap();
        assert_eq!(diff.file.status, mergewell_core::DiffStatus::Deleted);
        let c = change(&repo, "gone.txt");
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        let c = change(&repo, "gone.txt");
        assert_eq!((c.staged, c.unstaged), (Some(ChangeKind::Deleted), None));
    }

    // 6.
    #[test]
    fn missing_final_newlines_on_either_side() {
        for (name, before, after) in [
            ("hunk-eol-old", "a\nb", "a\nb\nc\n"),
            ("hunk-eol-new", "a\nb\n", "a\nb\nc"),
            ("hunk-eol-both", "a\nb", "a\nB"),
        ] {
            let (t, repo) = committed(name, "f.txt", before);
            t.write("f.txt", after);
            let diff = unstaged(&repo, "f.txt").unwrap();
            let c = change(&repo, "f.txt");
            repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
                .unwrap();
            assert_eq!(index_file(&t, "f.txt"), after, "{name}");
            // And back out.
            let s = staged(&repo, "f.txt").unwrap();
            let c = change(&repo, "f.txt");
            repo.unstage_hunks(&c, s.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
                .unwrap();
            assert_eq!(index_file(&t, "f.txt"), before, "{name}");
        }
    }

    // 7.
    #[test]
    fn crlf_files_with_and_without_autocrlf() {
        // Stored as CRLF: the \r must survive into the index.
        let (t, repo) = committed("hunk-crlf", "w.txt", "a\r\nb\r\nc\r\n");
        t.git(&["config", "core.autocrlf", "false"]);
        t.write("w.txt", "a\r\nB\r\nc\r\nd\r\n");
        let diff = unstaged(&repo, "w.txt").unwrap();
        assert!(
            diff.patch.as_ref().unwrap().hunks[0].lines[1]
                .text
                .ends_with('\r')
        );
        let c = change(&repo, "w.txt");
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        assert_eq!(index_file(&t, "w.txt"), "a\r\nB\r\nc\r\nd\r\n");

        // core.autocrlf=true: stored LF, CRLF on disk.
        let t = TempRepo::new("hunk-autocrlf");
        t.git(&["config", "core.autocrlf", "true"]);
        t.write("w.txt", "a\r\nb\r\nc\r\n");
        t.git(&["add", "."]);
        t.git(&["commit", "-q", "-m", "base"]);
        let repo = Repository::discover(t.path()).unwrap();
        t.write("w.txt", "a\r\nB\r\nc\r\nd\r\n");
        let diff = unstaged(&repo, "w.txt").unwrap();
        let picks = change_indexes(&diff, 0);
        let c = change(&repo, "w.txt");
        // Just "+B" and "-b": "+d" stays unstaged.
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&picks[..2]),
        };
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &sel)
            .unwrap();
        assert_eq!(index_file(&t, "w.txt"), "a\nB\nc\n");
    }

    // 8.
    #[test]
    fn renamed_file_hunks_keep_the_rename() {
        let (t, repo) = committed("hunk-rename", "old.txt", &numbered(20));
        t.git(&["mv", "old.txt", "moved.txt"]);
        let edited = numbered(20)
            .replace("line 2\n", "line 2 edited\n")
            .replace("line 18\n", "line 18 edited\n");
        t.write("moved.txt", &edited);

        // Staging a hunk of the edits on top of a staged rename.
        let diff = unstaged(&repo, "moved.txt").unwrap();
        let c = change(&repo, "moved.txt");
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        let c = change(&repo, "moved.txt");
        assert_eq!(c.staged, Some(ChangeKind::Renamed));
        assert!(index_file(&t, "moved.txt").contains("line 2 edited\n"));
        assert!(!index_file(&t, "moved.txt").contains("line 18 edited\n"));

        // Unstaging a hunk of a staged rename + edit keeps the rename staged.
        t.git(&["add", "moved.txt"]);
        let s = staged(&repo, "moved.txt").unwrap();
        assert_eq!(s.file.status, mergewell_core::DiffStatus::Renamed);
        assert_eq!(s.patch.as_ref().unwrap().hunks.len(), 2);
        let c = change(&repo, "moved.txt");
        repo.unstage_hunks(&c, s.patch.as_ref().unwrap(), &Selection::Hunks(vec![1]))
            .unwrap();
        let c = change(&repo, "moved.txt");
        assert_eq!(c.staged, Some(ChangeKind::Renamed), "{c:?}");
        assert_eq!(c.original_path.as_deref(), Some("old.txt"));
        let index = index_file(&t, "moved.txt");
        assert!(
            index.contains("line 2 edited\n") && index.contains("line 18\n"),
            "{index}"
        );
    }

    // 9.
    #[test]
    fn binary_and_non_utf8_files_have_no_hunks() {
        let t = TempRepo::new("hunk-binary");
        std::fs::write(t.path().join("b.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(t.path().join("latin1.txt"), b"caf\xe9\n").unwrap();
        t.git(&["add", "."]);
        t.git(&["commit", "-q", "-m", "base"]);
        let repo = Repository::discover(t.path()).unwrap();
        std::fs::write(t.path().join("b.bin"), [0u8, 9, 9, 9]).unwrap();
        std::fs::write(t.path().join("latin1.txt"), b"caf\xe9 au lait\n").unwrap();
        let bin = unstaged(&repo, "b.bin").unwrap();
        assert!(bin.file.binary && bin.patch.is_none());
        let latin = unstaged(&repo, "latin1.txt").unwrap();
        assert!(latin.patch.is_none(), "non-UTF-8 text must not offer hunks");
    }

    // 10.
    #[test]
    fn a_stale_diff_is_refused_and_changes_nothing() {
        let (t, repo) = committed("hunk-stale", "f.txt", &numbered(30));
        three_hunks(&t);
        let diff = unstaged(&repo, "f.txt").unwrap();
        // The file changes after the diff was read.
        t.write(
            "f.txt",
            &numbered(30).replace("line 2\n", "line 2 changed again\n"),
        );
        let c = change(&repo, "f.txt");
        let err = repo
            .stage_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("changed since its diff was shown"), "{err}");
        assert!(staged(&repo, "f.txt").is_none());
        let err = repo
            .discard_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("refresh and try again"), "{err}");
        assert!(
            repo.stashes().unwrap().is_empty(),
            "no backup for a refused discard"
        );
    }

    // 11.
    #[test]
    fn discarding_a_hunk_then_undo_restores_the_exact_bytes() {
        let (t, repo) = committed("hunk-discard", "f.txt", &numbered(30));
        three_hunks(&t);
        // A CRLF line and no final newline, to make "exact" mean something.
        let mut original = std::fs::read(t.path().join("f.txt")).unwrap();
        original.extend_from_slice(b"crlf\r\nend");
        std::fs::write(t.path().join("f.txt"), &original).unwrap();

        let diff = unstaged(&repo, "f.txt").unwrap();
        let c = change(&repo, "f.txt");
        assert!(
            repo.discard_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![1]))
                .unwrap()
        );
        let now = std::fs::read_to_string(t.path().join("f.txt")).unwrap();
        assert!(
            now.contains("line 15\n") && now.contains("line 2 edited"),
            "{now}"
        );
        let stashes = repo.stashes().unwrap();
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].discarded);
        assert_eq!(stashes[0].message, "Discarded: 1 hunk in f.txt");

        repo.undo_discard().unwrap();
        assert_eq!(std::fs::read(t.path().join("f.txt")).unwrap(), original);
        assert!(repo.stashes().unwrap().is_empty());
    }

    #[test]
    fn discarding_lines_of_an_untracked_file() {
        let (t, repo) = committed("hunk-discard-new", "keep.txt", "keep\n");
        t.write("new.txt", "one\ntwo\nthree\n");
        let diff = unstaged(&repo, "new.txt").unwrap();
        let picks = change_indexes(&diff, 0);
        let c = change(&repo, "new.txt");
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&[picks[1]]),
        };
        repo.discard_hunks(&c, diff.patch.as_ref().unwrap(), &sel)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(t.path().join("new.txt")).unwrap(),
            "one\nthree\n"
        );
        assert_eq!(
            repo.stashes().unwrap()[0].message,
            "Discarded: 1 line in new.txt"
        );
        // All of it: the file goes, and Undo brings it back.
        let diff = unstaged(&repo, "new.txt").unwrap();
        let c = change(&repo, "new.txt");
        repo.discard_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        assert!(!t.path().join("new.txt").exists());
        repo.undo_discard().unwrap();
        assert_eq!(
            std::fs::read_to_string(t.path().join("new.txt")).unwrap(),
            "one\nthree\n"
        );
    }

    // 12.
    #[test]
    fn first_file_of_a_repo_without_commits() {
        let t = TempRepo::new("hunk-fresh");
        t.write("first.txt", "a\nb\nc\n");
        let repo = Repository::discover(t.path()).unwrap();
        let diff = unstaged(&repo, "first.txt").unwrap();
        let picks = change_indexes(&diff, 0);
        let c = change(&repo, "first.txt");
        let sel = Selection::Lines {
            hunk: 0,
            lines: lines(&[picks[0], picks[1]]),
        };
        repo.stage_hunks(&c, diff.patch.as_ref().unwrap(), &sel)
            .unwrap();
        assert_eq!(index_file(&t, "first.txt"), "a\nb\n");
        assert_eq!(changes(&staged(&repo, "first.txt")), ["+a", "+b"]);
        assert_eq!(changes(&unstaged(&repo, "first.txt")), ["+c"]);
    }

    #[test]
    fn undo_never_overwrites_edits_made_after_the_discard() {
        let (t, repo) = committed("hunk-undo-edited", "f.txt", &numbered(30));
        three_hunks(&t);
        let diff = unstaged(&repo, "f.txt").unwrap();
        let c = change(&repo, "f.txt");
        repo.discard_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![0]))
            .unwrap();
        // A new edit after the discard.
        let text = std::fs::read_to_string(t.path().join("f.txt")).unwrap();
        let edited = text.replace("line 20\n", "line 20 new\n");
        t.write("f.txt", &edited);
        let err = repo.undo_discard().unwrap_err().to_string();
        assert!(err.contains("edited after the discard"), "{err}");
        assert_eq!(
            std::fs::read_to_string(t.path().join("f.txt")).unwrap(),
            edited
        );
        assert_eq!(repo.stashes().unwrap().len(), 1, "the backup stays");
    }

    #[test]
    fn restoring_a_hunk_backup_from_the_stash_list() {
        let (t, repo) = committed("hunk-restore-list", "f.txt", &numbered(30));
        three_hunks(&t);
        let before = std::fs::read(t.path().join("f.txt")).unwrap();
        let diff = unstaged(&repo, "f.txt").unwrap();
        let c = change(&repo, "f.txt");
        repo.discard_hunks(&c, diff.patch.as_ref().unwrap(), &Selection::Hunks(vec![2]))
            .unwrap();
        // Restore from the list, like the Stashes tab does.
        let index = repo.stashes().unwrap()[0].index;
        repo.restore_stash(index).unwrap();
        assert_eq!(std::fs::read(t.path().join("f.txt")).unwrap(), before);
    }
}

// ---- Diverged pulls and conflicts ------------------------------------------

mod conflicts {
    use mergewell_core::{
        ContinueOutcome, Operation, Pick, PullOutcome, PullStrategy, Region, Repository, Side,
        resolve_regions,
    };
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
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
        String::from_utf8(out.stdout).unwrap()
    }

    struct Pair {
        base: PathBuf,
        up: PathBuf,
        me: PathBuf,
    }

    impl Drop for Pair {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn identity(dir: &Path) {
        for (k, v) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
            ("pull.rebase", "false"),
        ] {
            git(dir, &["config", k, v]);
        }
        git(dir, &["config", "--unset", "pull.rebase"]);
    }

    /// An "up" repo and a clone "me" of it, both starting from `files`.
    fn pair(name: &str, files: &[(&str, &str)]) -> (Pair, Repository) {
        let base =
            std::env::temp_dir().join(format!("mergewell-conflict-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let up = base.join("up");
        std::fs::create_dir_all(&up).unwrap();
        git(&up, &["init", "-q", "-b", "main"]);
        identity(&up);
        for (p, c) in files {
            std::fs::write(up.join(p), c).unwrap();
        }
        git(&up, &["add", "."]);
        git(&up, &["commit", "-q", "-m", "base"]);
        git(&base, &["clone", "-q", "up", "me"]);
        let me = base.join("me");
        identity(&me);
        let repo = Repository::discover(&me).unwrap();
        (Pair { base, up, me }, repo)
    }

    fn commit(dir: &Path, path: &str, contents: &str, message: &str) {
        std::fs::write(dir.join(path), contents).unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    fn read(dir: &Path, path: &str) -> String {
        std::fs::read_to_string(dir.join(path)).unwrap()
    }

    fn parents(dir: &Path) -> usize {
        git(dir, &["log", "-1", "--format=%P"])
            .split_whitespace()
            .count()
    }

    #[test]
    fn diverged_pulls_merge_or_rebase_cleanly() {
        for strategy in [PullStrategy::Merge, PullStrategy::Rebase] {
            let (p, repo) = pair(
                &format!("clean-{strategy:?}"),
                &[("a", "a\n"), ("b", "b\n")],
            );
            commit(&p.up, "a", "a up\n", "up");
            commit(&p.me, "b", "b me\n", "me");
            let outcome = repo.pull_with(strategy).unwrap();
            assert_eq!(read(&p.me, "a"), "a up\n");
            assert_eq!(read(&p.me, "b"), "b me\n");
            assert_eq!(repo.operation(), None);
            match strategy {
                PullStrategy::Merge => {
                    assert_eq!(outcome, PullOutcome::Merged);
                    assert_eq!(parents(&p.me), 2);
                }
                PullStrategy::Rebase => {
                    assert_eq!(outcome, PullOutcome::Rebased);
                    assert_eq!(parents(&p.me), 1);
                    assert_eq!(git(&p.me, &["log", "-1", "--format=%s"]).trim(), "me");
                    assert_eq!(repo.upstream_status().unwrap().ahead, 1);
                    assert_eq!(repo.upstream_status().unwrap().behind, 0);
                }
            }
        }
    }

    #[test]
    fn only_behind_fast_forwards_whatever_the_strategy() {
        let (p, repo) = pair("ff", &[("a", "a\n")]);
        commit(&p.up, "a", "a1\n", "one");
        commit(&p.up, "a", "a2\n", "two");
        assert_eq!(
            repo.pull_with(PullStrategy::Merge).unwrap(),
            PullOutcome::FastForwarded { commits: 2 }
        );
        assert_eq!(
            repo.pull_with(PullStrategy::Rebase).unwrap(),
            PullOutcome::UpToDate
        );
    }

    #[test]
    fn merge_conflict_resolved_by_picking_and_continued() {
        let (p, repo) = pair("merge", &[("f", "a\nb\nc\n")]);
        commit(&p.up, "f", "a\nTHEIRS\nc\n", "theirs");
        commit(&p.me, "f", "a\nMINE\nc\n", "mine");
        assert_eq!(
            repo.pull_with(PullStrategy::Merge).unwrap(),
            PullOutcome::Conflicts
        );
        let op = repo.operation().unwrap();
        assert_eq!(
            op,
            Operation::Merge {
                incoming: "origin/main".into()
            }
        );
        assert!(!op.yours_is_theirs());
        assert!(repo.has_unmerged().unwrap());

        let file = repo.conflict_file("f").unwrap();
        assert!(file.sides.base && file.sides.ours && file.sides.theirs);
        assert!(!file.delete_vs_modify());
        assert_eq!(file.conflict_count(), 1);
        let regions = file.regions.unwrap();
        let Region::Conflict {
            ours, base, theirs, ..
        } = &regions[1]
        else {
            panic!()
        };
        assert_eq!(
            (ours.as_str(), base.as_deref(), theirs.as_str()),
            ("MINE\n", Some("b\n"), "THEIRS\n")
        );

        let resolved = resolve_regions(&regions, &[Some(Pick::OursThenTheirs)]).unwrap();
        repo.write_resolution("f", &resolved).unwrap();
        assert!(!repo.has_unmerged().unwrap());
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(repo.operation(), None);
        assert_eq!(parents(&p.me), 2);
        assert_eq!(read(&p.me, "f"), "a\nMINE\nTHEIRS\nc\n");
    }

    #[test]
    fn rebase_conflict_swaps_sides_and_replays_the_rest() {
        let (p, repo) = pair("rebase", &[("f", "a\nb\nc\n"), ("g", "g\n")]);
        commit(&p.up, "f", "a\nTHEIRS\nc\n", "theirs");
        commit(&p.me, "f", "a\nMINE\nc\n", "mine");
        commit(&p.me, "g", "g mine\n", "clean one");
        assert_eq!(
            repo.pull_with(PullStrategy::Rebase).unwrap(),
            PullOutcome::Conflicts
        );
        let op = repo.operation().unwrap();
        assert_eq!(
            op,
            Operation::Rebase {
                branch: Some("main".into()),
                onto: "origin/main".into(),
                onto_sha: git(&p.me, &["rev-parse", "origin/main"]).trim().into(),
                step: 1,
                total: 2,
                commit: Some("mine".into()),
            }
        );
        // In a rebase your commit is git's "theirs".
        assert!(op.yours_is_theirs());
        repo.resolve_with("f", Side::Theirs).unwrap();
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(repo.operation(), None);
        assert_eq!(read(&p.me, "f"), "a\nMINE\nc\n");
        assert_eq!(read(&p.me, "g"), "g mine\n");
        let subjects = git(&p.me, &["log", "--format=%s"]);
        assert_eq!(
            subjects.lines().collect::<Vec<_>>(),
            ["clean one", "mine", "theirs", "base"]
        );
    }

    #[test]
    fn a_rebase_can_stop_more_than_once() {
        let (p, repo) = pair("rebase-twice", &[("f", "a\n"), ("g", "g\n")]);
        commit(&p.up, "f", "f up\n", "up f");
        commit(&p.up, "g", "g up\n", "up g");
        commit(&p.me, "f", "f me\n", "me f");
        commit(&p.me, "g", "g me\n", "me g");
        assert_eq!(
            repo.pull_with(PullStrategy::Rebase).unwrap(),
            PullOutcome::Conflicts
        );
        repo.resolve_with("f", Side::Theirs).unwrap();
        assert_eq!(
            repo.continue_operation().unwrap(),
            ContinueOutcome::MoreConflicts
        );
        assert!(matches!(
            repo.operation(),
            Some(Operation::Rebase {
                step: 2,
                total: 2,
                ..
            })
        ));
        // Later stops show the common ancestor too.
        let regions = repo.conflict_file("g").unwrap().regions.unwrap();
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Conflict { base: Some(b), .. } if b == "g\n")),
            "{regions:?}"
        );
        // Keeping upstream's g leaves "me g" empty: git drops it.
        repo.resolve_with("g", Side::Ours).unwrap();
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(
            (read(&p.me, "f"), read(&p.me, "g")),
            ("f me\n".into(), "g up\n".into())
        );
        let subjects = git(&p.me, &["log", "--format=%s"]);
        assert_eq!(
            subjects.lines().collect::<Vec<_>>(),
            ["me f", "up g", "up f", "base"]
        );
    }

    #[test]
    fn skipping_drops_the_commit_a_rebase_stopped_at() {
        let (p, repo) = pair("rebase-skip", &[("f", "a\n"), ("g", "g\n")]);
        commit(&p.up, "f", "f up\n", "up f");
        commit(&p.me, "f", "f me\n", "me f");
        commit(&p.me, "g", "g me\n", "me g");
        assert_eq!(
            repo.pull_with(PullStrategy::Rebase).unwrap(),
            PullOutcome::Conflicts
        );
        // Don't resolve "me f": leave it out and carry on.
        assert_eq!(repo.skip_commit().unwrap(), ContinueOutcome::Done);
        assert_eq!(
            (read(&p.me, "f"), read(&p.me, "g")),
            ("f up\n".into(), "g me\n".into())
        );
        let subjects = git(&p.me, &["log", "--format=%s"]);
        assert_eq!(
            subjects.lines().collect::<Vec<_>>(),
            ["me g", "up f", "base"]
        );
    }

    #[test]
    fn aborting_puts_everything_back() {
        for strategy in [PullStrategy::Merge, PullStrategy::Rebase] {
            let (p, repo) = pair(&format!("abort-{strategy:?}"), &[("f", "a\n")]);
            commit(&p.up, "f", "up\n", "up");
            commit(&p.me, "f", "me\n", "me");
            let head = git(&p.me, &["rev-parse", "HEAD"]);
            assert_eq!(repo.pull_with(strategy).unwrap(), PullOutcome::Conflicts);
            repo.abort_operation().unwrap();
            assert_eq!(repo.operation(), None);
            assert_eq!(git(&p.me, &["rev-parse", "HEAD"]), head);
            assert_eq!(read(&p.me, "f"), "me\n");
        }
    }

    #[test]
    fn deleted_on_one_side_changed_on_the_other() {
        let (p, repo) = pair("delete", &[("f", "a\n"), ("keep", "k\n")]);
        commit(&p.up, "f", "changed upstream\n", "change");
        std::fs::remove_file(p.me.join("f")).unwrap();
        git(&p.me, &["commit", "-qam", "delete"]);
        assert_eq!(
            repo.pull_with(PullStrategy::Merge).unwrap(),
            PullOutcome::Conflicts
        );
        let file = repo.conflict_file("f").unwrap();
        assert!(file.delete_vs_modify());
        assert!(!file.sides.ours && file.sides.theirs);
        assert!(file.regions.is_none());
        repo.resolve_with("f", Side::Ours).unwrap(); // ours deleted it
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert!(!p.me.join("f").exists());
    }

    #[test]
    fn binary_conflict_takes_a_whole_side() {
        let (p, repo) = pair("binary", &[("b.bin", "\0base")]);
        commit(&p.up, "b.bin", "\0up", "up");
        commit(&p.me, "b.bin", "\0me", "me");
        assert_eq!(
            repo.pull_with(PullStrategy::Merge).unwrap(),
            PullOutcome::Conflicts
        );
        assert!(repo.conflict_file("b.bin").unwrap().regions.is_none());
        repo.resolve_with("b.bin", Side::Theirs).unwrap();
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(read(&p.me, "b.bin"), "\0up");
    }

    #[test]
    fn mark_resolved_waits_for_the_markers_to_go() {
        let (p, repo) = pair("mark", &[("f", "a\n")]);
        commit(&p.up, "f", "up\n", "up");
        commit(&p.me, "f", "me\n", "me");
        repo.pull_with(PullStrategy::Merge).unwrap();
        let err = repo.mark_resolved("f").unwrap_err().to_string();
        assert!(err.contains("still has conflict markers"), "{err}");
        std::fs::write(p.me.join("f"), "edited by hand\n").unwrap();
        repo.mark_resolved("f").unwrap();
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(read(&p.me, "f"), "edited by hand\n");
    }

    #[test]
    fn uncommitted_changes_are_stashed_and_put_back() {
        let (p, repo) = pair("autostash", &[("a", "a\n"), ("b", "b\n"), ("w", "w\n")]);
        commit(&p.up, "a", "a up\n", "up");
        commit(&p.me, "b", "b me\n", "me");
        std::fs::write(p.me.join("w"), "work in progress\n").unwrap();
        assert_eq!(
            repo.pull_with(PullStrategy::Rebase).unwrap(),
            PullOutcome::Rebased
        );
        assert_eq!(read(&p.me, "w"), "work in progress\n");
        assert_eq!(read(&p.me, "a"), "a up\n");
    }

    #[test]
    fn reads_pull_rebase_from_config() {
        let (p, repo) = pair("pref", &[("a", "a\n")]);
        assert_eq!(repo.pull_preference(), None);
        git(&p.me, &["config", "pull.rebase", "true"]);
        assert_eq!(repo.pull_preference(), Some(PullStrategy::Rebase));
        git(&p.me, &["config", "pull.rebase", "false"]);
        assert_eq!(repo.pull_preference(), Some(PullStrategy::Merge));
    }
}

// ---- History, blame, and joining branches ------------------------------------

mod history {
    use super::*;
    use mergewell_core::{
        ApplyOutcome, ContinueOutcome, HistoryFilter, HistoryQuery, Operation, PullOutcome,
        PullStrategy, Side,
    };

    fn out(t: &TempRepo, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&t.0)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(t: &TempRepo, path: &str, contents: &str, message: &str) -> String {
        t.write(path, contents);
        t.git(&["add", "-A"]);
        t.git(&["commit", "-q", "-m", message]);
        out(t, &["rev-parse", "HEAD"])
    }

    fn open(t: &TempRepo) -> Repository {
        Repository::discover(t.path()).unwrap()
    }

    fn subjects(repo: &Repository, filter: HistoryFilter) -> Vec<String> {
        repo.history(&HistoryQuery {
            filter: Some(filter),
            limit: 50,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .map(|c| c.summary)
        .collect()
    }

    /// `main` with one commit, `side` with `f` changed, checked out on main.
    fn two_branches(name: &str, main: &str, side: &str) -> (TempRepo, Repository) {
        let t = TempRepo::new(name);
        commit(&t, "f", "a\nb\nc\n", "base");
        t.git(&["switch", "-q", "-c", "side"]);
        commit(&t, "f", side, "on side");
        t.git(&["switch", "-q", "main"]);
        commit(
            &t,
            if main.is_empty() { "g" } else { "f" },
            if main.is_empty() { "g\n" } else { main },
            "on main",
        );
        let repo = open(&t);
        (t, repo)
    }

    #[test]
    fn searches_by_message_author_and_path_literally() {
        let t = TempRepo::new("search");
        commit(&t, "src/a[1].rs", "1\n", "Add [thing]");
        commit(
            &t,
            "docs/b.md",
            "1\n",
            "Second\n\nmentions a THING in the body\n\nCo-authored-by: Ann <ann@e>",
        );
        t.git(&[
            "-c",
            "user.name=Zoë",
            "-c",
            "user.email=zoe@example.org",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "Third",
        ]);
        let repo = open(&t);
        assert_eq!(
            subjects(&repo, HistoryFilter::Message("thing".into())),
            ["Second", "Add [thing]"]
        );
        // Not a pattern: brackets and dots are just text.
        assert_eq!(
            subjects(&repo, HistoryFilter::Message("[thing]".into())),
            ["Add [thing]"]
        );
        assert!(subjects(&repo, HistoryFilter::Message("t.ing".into())).is_empty());
        assert_eq!(
            subjects(&repo, HistoryFilter::Author("ZOE@".into())),
            ["Third"]
        );
        assert_eq!(
            subjects(&repo, HistoryFilter::Path("A[1]".into())),
            ["Add [thing]"]
        );
        assert_eq!(
            subjects(&repo, HistoryFilter::Path("DOCS/".into())),
            ["Second"]
        );
        assert!(subjects(&repo, HistoryFilter::Path("a?1".into())).is_empty());
        // Text that looks like an option or magic stays text.
        for odd in ["--all", "-n1", ":(exclude)x", "\\"] {
            for f in [
                HistoryFilter::Message(odd.into()),
                HistoryFilter::Author(odd.into()),
                HistoryFilter::Path(odd.into()),
            ] {
                assert!(subjects(&repo, f).is_empty(), "{odd}");
            }
        }
        let all = repo.log(10).unwrap();
        assert_eq!(all[1].coauthors[0].email, "ann@e");
        assert_eq!(
            (all[0].author.as_str(), all[0].email.as_str()),
            ("Zoë", "zoe@example.org")
        );
        let page = repo
            .history(&HistoryQuery {
                skip: 1,
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].summary, "Second");
    }

    #[test]
    fn file_history_follows_renames_and_odd_names() {
        let t = TempRepo::new("follow");
        commit(&t, "old*.txt", "one\ntwo\nthree\n", "create");
        commit(&t, "oldX.txt", "other\n", "decoy");
        t.git(&["mv", "old*.txt", ":new.txt"]);
        t.git(&["commit", "-q", "-m", "rename"]);
        commit(&t, ":new.txt", "one\ntwo\nTHREE\n", "edit");
        assert_eq!(
            subjects(&open(&t), HistoryFilter::File(":new.txt".into())),
            ["edit", "rename", "create"]
        );
    }

    #[test]
    fn blames_lines_including_uncommitted_ones() {
        let t = TempRepo::new("blame");
        let first = commit(&t, "-f.txt", "one\ntwo\n", "first");
        let second = commit(&t, "-f.txt", "one\nTWO\n", "second");
        t.write("-f.txt", "one\nTWO\nthree\n");
        let lines = open(&t).blame("-f.txt").unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            (lines[0].sha.as_str(), lines[0].text.as_str()),
            (first.as_str(), "one")
        );
        assert_eq!(
            (lines[1].sha.as_str(), lines[1].summary.as_str()),
            (second.as_str(), "second")
        );
        assert!(!lines[2].committed() && lines[1].committed());
        assert_eq!(lines[0].email, "test@example.com");
        assert!(open(&t).blame("missing").is_err());
    }

    #[test]
    fn detail_says_whether_a_commit_is_here_and_unpushed_lists_the_rest() {
        let (t, repo) = two_branches("onhead", "", "a\nS\nc\n");
        let side = out(&t, &["rev-parse", "side"]);
        assert_eq!(repo.commit_detail(&side).unwrap().on_head, Some(false));
        assert_eq!(repo.commit_detail("HEAD").unwrap().on_head, Some(true));
        assert_eq!(
            repo.commit_detail("HEAD").unwrap().email,
            "test@example.com"
        );
        assert!(repo.unpushed().unwrap().is_empty()); // no remote at all
        t.git(&["remote", "add", "origin", "https://example.org/x/y.git"]);
        t.git(&["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
        // Every local branch's commits, not just this one's.
        let mut unpushed = open(&t).unpushed().unwrap();
        let mut expected = vec![out(&t, &["rev-parse", "HEAD"]), side];
        unpushed.sort();
        expected.sort();
        assert_eq!(unpushed, expected);
    }

    #[test]
    fn merges_a_branch_even_if_a_tag_has_its_name() {
        let (t, repo) = two_branches("join-merge", "", "a\nS\nc\n");
        t.git(&["tag", "side", "HEAD"]); // "side" alone now means the tag
        t.write("untracked-edit", "x\n");
        t.write("g", "dirty\n");
        let side = repo.branch_ref("side").unwrap();
        assert_eq!(side, "refs/heads/side");
        assert_eq!(repo.branch_ref("nope"), None);
        assert_eq!(repo.count_commits(&side, "HEAD").unwrap(), 1);
        assert_eq!(
            repo.join_branch(&side, PullStrategy::Merge).unwrap(),
            PullOutcome::Merged
        );
        assert_eq!(
            out(&t, &["log", "-1", "--format=%s"]),
            "Merge branch 'side'"
        );
        assert_eq!(
            std::fs::read_to_string(t.path().join("f")).unwrap(),
            "a\nS\nc\n"
        );
        // Uncommitted work came through.
        assert_eq!(
            std::fs::read_to_string(t.path().join("g")).unwrap(),
            "dirty\n"
        );
        assert_eq!(
            repo.join_branch(&side, PullStrategy::Merge).unwrap(),
            PullOutcome::UpToDate
        );
        // The other way it's a fast-forward.
        t.git(&["checkout", "-q", "g"]);
        t.git(&["switch", "-q", "refs/heads/side", "--detach"]);
        t.git(&["switch", "-q", "-C", "behind"]);
        assert!(matches!(
            open(&t)
                .join_branch("refs/heads/main", PullStrategy::Merge)
                .unwrap(),
            PullOutcome::FastForwarded { commits: 2 }
        ));
        assert!(open(&t).join_branch("--help", PullStrategy::Merge).is_err());
    }

    #[test]
    fn merge_conflict_names_the_branch_and_continues() {
        let (t, repo) = two_branches("join-conflict", "a\nM\nc\n", "a\nS\nc\n");
        assert_eq!(
            repo.join_branch("refs/heads/side", PullStrategy::Merge)
                .unwrap(),
            PullOutcome::Conflicts
        );
        assert_eq!(
            repo.operation(),
            Some(Operation::Merge {
                incoming: "side".into()
            })
        );
        // One thing at a time.
        assert!(
            repo.join_branch("refs/heads/side", PullStrategy::Rebase)
                .is_err()
        );
        assert!(repo.cherry_pick(&out(&t, &["rev-parse", "side"])).is_err());
        repo.resolve_with("f", Side::Theirs).unwrap();
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(out(&t, &["log", "-1", "--format=%P"]).split(' ').count(), 2);
    }

    #[test]
    fn rebases_onto_a_branch_and_says_which_and_what_was_pushed() {
        let (t, repo) = two_branches("join-rebase", "a\nM\nc\n", "a\nS\nc\n");
        t.git(&["switch", "-q", "side"]);
        let before = out(&t, &["rev-parse", "HEAD"]);
        assert_eq!(repo.pushed_since("refs/heads/main").unwrap(), 0);
        t.git(&["update-ref", "refs/remotes/origin/side", "HEAD"]);
        assert_eq!(repo.pushed_since("refs/heads/main").unwrap(), 1);
        assert_eq!(
            repo.join_branch("refs/heads/main", PullStrategy::Rebase)
                .unwrap(),
            PullOutcome::Conflicts
        );
        let main = out(&t, &["rev-parse", "main"]);
        assert!(matches!(
            repo.operation(),
            Some(Operation::Rebase { onto, onto_sha, branch, .. })
                if onto == "main" && onto_sha == main && branch.as_deref() == Some("side")
        ));
        repo.abort_operation().unwrap();
        assert_eq!(out(&t, &["rev-parse", "HEAD"]), before);
        // A clean one.
        t.git(&["switch", "-q", "-c", "clean", "main~1"]);
        commit(&t, "new", "n\n", "clean work");
        assert_eq!(
            open(&t)
                .join_branch("refs/heads/main", PullStrategy::Rebase)
                .unwrap(),
            PullOutcome::Rebased
        );
        assert_eq!(out(&t, &["rev-parse", "HEAD~1"]), main);
    }

    #[test]
    fn cherry_picks_and_reverts() {
        let (t, repo) = two_branches("pick", "", "a\nS\nc\n");
        let side = out(&t, &["rev-parse", "side"]);
        assert_eq!(repo.cherry_pick(&side).unwrap(), ApplyOutcome::Done);
        assert_eq!(out(&t, &["log", "-1", "--format=%s"]), "on side");
        // Again: nothing to do, and nothing left half done.
        let again = repo.cherry_pick(&side).unwrap_err().to_string();
        assert!(again.contains("already has those changes"), "{again}");
        assert_eq!(repo.operation(), None);
        assert_eq!(repo.status().unwrap().len(), 0);

        let head = out(&t, &["rev-parse", "HEAD"]);
        assert_eq!(repo.revert(&head).unwrap(), ApplyOutcome::Done);
        assert_eq!(
            std::fs::read_to_string(t.path().join("f")).unwrap(),
            "a\nb\nc\n"
        );
        assert!(repo.cherry_pick("--abort").is_err());
        assert!(repo.revert("HEAD").is_err());
    }

    #[test]
    fn conflicting_cherry_pick_and_revert_continue_skip_or_abort() {
        let (t, repo) = two_branches("pick-conflict", "a\nM\nc\n", "a\nS\nc\n");
        let side = out(&t, &["rev-parse", "side"]);
        let main = out(&t, &["rev-parse", "HEAD"]);
        assert_eq!(repo.cherry_pick(&side).unwrap(), ApplyOutcome::Conflicts);
        assert_eq!(repo.operation(), Some(Operation::CherryPick));
        assert!(repo.conflict_file("f").unwrap().conflict_count() == 1);
        repo.abort_operation().unwrap();
        assert_eq!(out(&t, &["rev-parse", "HEAD"]), main);

        repo.cherry_pick(&side).unwrap();
        repo.resolve_with("f", Side::Theirs).unwrap();
        assert_eq!(repo.continue_operation().unwrap(), ContinueOutcome::Done);
        assert_eq!(out(&t, &["log", "-1", "--format=%s"]), "on side");

        // Reverting the older change now conflicts; skipping drops it.
        assert_eq!(repo.revert(&main).unwrap(), ApplyOutcome::Conflicts);
        assert_eq!(repo.operation(), Some(Operation::Revert));
        assert_eq!(repo.skip_commit().unwrap(), ContinueOutcome::Done);
        assert_eq!(repo.operation(), None);
        assert_eq!(repo.status().unwrap().len(), 0);
    }

    #[test]
    fn reverts_a_merge_against_its_first_parent() {
        let (t, repo) = two_branches("revert-merge", "", "a\nS\nc\n");
        repo.join_branch("refs/heads/side", PullStrategy::Merge)
            .unwrap();
        let merge = out(&t, &["rev-parse", "HEAD"]);
        assert_eq!(repo.revert(&merge).unwrap(), ApplyOutcome::Done);
        assert_eq!(
            std::fs::read_to_string(t.path().join("f")).unwrap(),
            "a\nb\nc\n"
        );
        assert!(t.path().join("g").exists());
    }

    #[test]
    fn reverting_twice_says_why_and_leaves_nothing_behind() {
        let (t, repo) = two_branches("revert-twice", "", "a\nS\nc\n");
        let head = out(&t, &["rev-parse", "HEAD"]);
        assert_eq!(repo.revert(&head).unwrap(), ApplyOutcome::Done);
        let e = repo.revert(&head).unwrap_err().to_string();
        assert!(e.contains("nothing to undo"), "{e}");
        assert_eq!(repo.operation(), None);
        assert!(!t.path().join(".git/MERGE_MSG").exists());
        assert_eq!(repo.status().unwrap().len(), 0);
    }

    #[test]
    fn a_revert_resolved_to_nothing_says_to_skip() {
        let (t, repo) = two_branches("revert-empty", "a\nM\nc\n", "a\nS\nc\n");
        let first = out(&t, &["rev-parse", "HEAD"]);
        commit(&t, "f", "a\nM2\nc\n", "more");
        assert_eq!(repo.revert(&first).unwrap(), ApplyOutcome::Conflicts);
        repo.resolve_with("f", Side::Ours).unwrap();
        let e = repo.continue_operation().unwrap_err().to_string();
        assert!(e.contains("skip this commit"), "{e}");
        assert_eq!(repo.skip_commit().unwrap(), ContinueOutcome::Done);
        assert_eq!(repo.operation(), None);
    }

    #[test]
    fn a_merge_cant_be_skipped_and_a_pull_waits_for_it() {
        let (_t, repo) = two_branches("merge-skip", "a\nM\nc\n", "a\nS\nc\n");
        repo.join_branch("refs/heads/side", PullStrategy::Merge)
            .unwrap();
        let e = repo.skip_commit().unwrap_err().to_string();
        assert!(e.contains("can't be skipped"), "{e}");
        assert!(repo.has_unmerged().unwrap());
        let e = repo.pull_with(PullStrategy::Merge).unwrap_err().to_string();
        assert!(e.contains("finish or abort the merge"), "{e}");
    }

    #[test]
    fn says_when_uncommitted_changes_clash_with_the_result() {
        for strategy in [PullStrategy::Merge, PullStrategy::Rebase] {
            let (t, repo) = two_branches(&format!("autostash-{strategy:?}"), "", "a\nS\nc\n");
            t.write("f", "a\nDIRTY\nc\n");
            assert_eq!(
                repo.join_branch("refs/heads/side", strategy).unwrap(),
                PullOutcome::StashConflicts
            );
            assert_eq!(repo.operation(), None);
            assert_eq!(repo.stashes().unwrap().len(), 1, "still stashed");
        }
    }

    #[test]
    fn pushed_merges_count_and_tags_dont_rename_the_banner() {
        let (t, repo) = two_branches("pushed-merge", "a\nM\nc\n", "a\nS\nc\n");
        t.git(&["tag", "main", "HEAD"]);
        t.git(&["switch", "-q", "side"]);
        assert_eq!(
            repo.join_branch("refs/heads/main", PullStrategy::Rebase)
                .unwrap(),
            PullOutcome::Conflicts
        );
        assert!(matches!(repo.operation(), Some(Operation::Rebase { onto, .. }) if onto == "main"));
        repo.abort_operation().unwrap();
        t.git(&["switch", "-q", "-c", "m", "refs/heads/main~1"]);
        commit(&t, "h", "h\n", "on m");
        t.git(&["merge", "-q", "--no-ff", "-m", "join", "side"]);
        t.git(&["update-ref", "refs/remotes/origin/m", "HEAD"]);
        assert_eq!(repo.pushed_since("refs/heads/side").unwrap(), 2);
    }

    #[test]
    fn branches_named_like_options_do_nothing() {
        let (t, repo) = two_branches("option-branch", "", "a\nS\nc\n");
        let main = out(&t, &["rev-parse", "main"]);
        for name in ["--force-create=main", "--orphan=evil", "-d"] {
            assert!(
                repo.switch_branch(name, mergewell_core::SwitchMode::BringChanges)
                    .is_err()
            );
        }
        assert_eq!(out(&t, &["rev-parse", "main"]), main);
        assert_eq!(repo.current_branch().as_deref(), Some("main"));
    }

    #[test]
    fn unpushed_in_a_repo_without_commits() {
        let t = TempRepo::new("unpushed-empty");
        t.git(&["remote", "add", "origin", "https://example.org/x/y.git"]);
        assert!(open(&t).unpushed().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn resolving_never_writes_through_a_link() {
        let (t, repo) = two_branches("link", "a\nM\nc\n", "a\nS\nc\n");
        repo.join_branch("refs/heads/side", PullStrategy::Merge)
            .unwrap();
        let outside = t.path().join("outside");
        std::fs::write(&outside, "keep").unwrap();
        std::fs::remove_file(t.path().join("f")).unwrap();
        std::os::unix::fs::symlink(&outside, t.path().join("f")).unwrap();
        assert!(repo.write_resolution("f", "changed").is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(repo.conflict_file("f").unwrap().regions.is_none());
    }
}
