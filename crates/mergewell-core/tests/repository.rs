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
