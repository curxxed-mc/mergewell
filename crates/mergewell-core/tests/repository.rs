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
