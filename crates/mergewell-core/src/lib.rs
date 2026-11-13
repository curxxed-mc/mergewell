//! Local Git operations for Mergewell.
//!
//! Reads (repository discovery, HEAD, remotes) go through `gix`. Anything that
//! touches the working tree or the network shells out to the user's `git`, so
//! their config, credential helpers, SSH keys, hooks and signing all just work.

mod status;

use std::path::{Path, PathBuf};
use std::process::Command;

pub use status::{ChangeKind, FileChange, parse_porcelain_v1};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not open a Git repository at {path}: {message}")]
    Open { path: PathBuf, message: String },
    #[error("{0} is a bare repository; Mergewell needs a working tree")]
    Bare(PathBuf),
    #[error("`git {command}` failed: {stderr}")]
    GitCommand { command: String, stderr: String },
    #[error("could not run `git` (is it installed?): {0}")]
    Spawn(#[from] std::io::Error),
}

/// A remote and its fetch URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

/// An open, non-bare Git repository.
pub struct Repository {
    inner: gix::Repository,
    workdir: PathBuf,
}

impl Repository {
    /// Finds the repository containing `path`, walking up parent directories.
    pub fn discover(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let inner = gix::discover(path).map_err(|e| Error::Open {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        let workdir = inner
            .workdir()
            .ok_or_else(|| Error::Bare(path.to_path_buf()))?
            .to_path_buf();
        Ok(Self { inner, workdir })
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// The short name of the checked-out branch, or `None` on a detached HEAD.
    pub fn current_branch(&self) -> Option<String> {
        self.inner
            .head_name()
            .ok()
            .flatten()
            .map(|name| name.shorten().to_string())
    }

    /// All configured remotes that have a fetch URL.
    pub fn remotes(&self) -> Vec<Remote> {
        self.inner
            .remote_names()
            .into_iter()
            .filter_map(|name| {
                let name: &gix::bstr::BStr = name.as_ref();
                let remote = self.inner.find_remote(name).ok()?;
                let url = remote.url(gix::remote::Direction::Fetch)?;
                Some(Remote {
                    name: name.to_string(),
                    url: url.to_bstring().to_string(),
                })
            })
            .collect()
    }

    /// The remote used for forge integration: `origin` if present, else the first one.
    pub fn primary_remote(&self) -> Option<Remote> {
        let remotes = self.remotes();
        remotes
            .iter()
            .find(|r| r.name == "origin")
            .cloned()
            .or_else(|| remotes.into_iter().next())
    }

    /// Changed, staged and untracked files in the working tree.
    pub fn status(&self) -> Result<Vec<FileChange>> {
        let out = self.git(&["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
        Ok(parse_porcelain_v1(&out))
    }

    /// Runs `git` in the working tree and returns stdout.
    fn git(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.workdir)
            .args(args)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()?;
        if !output.status.success() {
            return Err(Error::GitCommand {
                command: args.join(" "),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}
