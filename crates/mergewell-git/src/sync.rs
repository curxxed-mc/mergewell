//! Clone, pull and push.

use std::path::Path;
use std::sync::Arc;

use git2::build::{CheckoutBuilder, RepoBuilder};
use git2::{ErrorCode, FetchOptions, FetchPrune, PushOptions, RemoteCallbacks, Repository};
use mergewell_model::Person;

use crate::http::{check_url, online};
use crate::local::{
    checkout, current_branch, head_commit, ready, remote_name, signature, upstream,
};
use crate::{Credential, Error, LocalRepo, Result, Transfer};

/// What a pull did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pulled {
    UpToDate,
    /// This many commits came in.
    Updated {
        commits: usize,
    },
    /// The same, combined with commits that only exist here.
    Merged {
        commits: usize,
    },
    /// Both sides have new commits. Nothing changed here: pull again with an
    /// author to combine them.
    Diverged {
        ahead: usize,
        behind: usize,
    },
}

/// Clones into `dir`, which must not exist yet. What's unfinished is in a
/// folder next to it, so a clone that's there is whole.
pub fn clone(
    url: &str,
    dir: &Path,
    credential: Option<Credential>,
    transfer: Arc<Transfer>,
) -> Result<LocalRepo> {
    check_url(url)?;
    let parent = dir
        .parent()
        .ok_or_else(|| Error::other("There's no folder to clone into."))?;
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    if dir.exists() {
        return Err(Error::other(format!(
            "There's already a folder \"{name}\"."
        )));
    }
    std::fs::create_dir_all(parent).map_err(Error::io(name.clone()))?;
    let partial = parent.join(format!(".cloning-{name}"));
    if partial.exists() {
        std::fs::remove_dir_all(&partial).map_err(Error::io(name.clone()))?;
    }
    let cloned = online(credential, transfer.clone(), || {
        let mut files = CheckoutBuilder::new();
        files.progress(|_, done, total| transfer.set(done, total));
        RepoBuilder::new()
            .fetch_options(fetch_options(&transfer))
            .with_checkout(files)
            .clone(url, &partial)?;
        Ok(())
    });
    if let Err(e) = cloned {
        // Best effort: the next attempt clears it too.
        let _ = std::fs::remove_dir_all(&partial);
        return Err(e);
    }
    std::fs::rename(&partial, dir).map_err(Error::io(name))?;
    LocalRepo::open(dir)
}

fn fetch_options(transfer: &Transfer) -> FetchOptions<'_> {
    let mut callbacks = RemoteCallbacks::new();
    callbacks.transfer_progress(|p| {
        transfer.set(p.received_objects(), p.total_objects());
        !transfer.is_cancelled()
    });
    let mut options = FetchOptions::new();
    options.remote_callbacks(callbacks).prune(FetchPrune::On);
    options
}

impl LocalRepo {
    /// Asks the server what's new. Doesn't touch any files.
    pub fn fetch(&self, credential: Option<Credential>, transfer: Arc<Transfer>) -> Result<()> {
        let _guard = self.lock();
        fetch(&self.git()?, credential, transfer)
    }

    /// Fetches, then brings the checked-out branch up to date. If there are
    /// new commits on both sides it only combines them when given the
    /// `merger` to do so as.
    pub fn pull(
        &self,
        credential: Option<Credential>,
        transfer: Arc<Transfer>,
        merger: Option<&Person>,
    ) -> Result<Pulled> {
        let _guard = self.lock();
        let git = self.git()?;
        ready(&git)?;
        let branch = current_branch(&git)?
            .ok_or_else(|| Error::other("Switch to a branch before pulling."))?;
        fetch(&git, credential, transfer)?;
        let Some((name, theirs)) = upstream(&git, &branch) else {
            return Err(Error::other(format!(
                "\"{branch}\" isn't on the server, so there's nothing to pull."
            )));
        };
        let theirs = git.find_commit(theirs)?;
        let refname = format!("refs/heads/{branch}");
        let Some(ours) = head_commit(&git)? else {
            // Cloned while empty, and somebody pushed since.
            checkout(&git, theirs.as_object(), true)?;
            git.reference(&refname, theirs.id(), false, "pull: first commits")?;
            return Ok(Pulled::Updated { commits: 1 });
        };
        let (ahead, behind) = git.graph_ahead_behind(ours.id(), theirs.id())?;
        if behind == 0 {
            return Ok(Pulled::UpToDate);
        }
        if ahead == 0 {
            checkout(&git, theirs.as_object(), true)?;
            git.reference(&refname, theirs.id(), true, "pull: Fast-forward")?;
            return Ok(Pulled::Updated { commits: behind });
        }
        let Some(merger) = merger else {
            return Ok(Pulled::Diverged { ahead, behind });
        };
        let who = signature(merger)?;
        // Worked out in memory, so a conflict leaves nothing behind.
        let mut merged = git.merge_commits(&ours, &theirs, None)?;
        if merged.has_conflicts() {
            return Err(Error::Conflicts(conflicting(&merged)?));
        }
        let tree = git.find_tree(merged.write_tree_to(&git)?)?;
        let message = format!("Merge remote-tracking branch '{name}'\n");
        // On no branch until the files are in place.
        let id = git.commit(None, &who, &who, &message, &tree, &[&ours, &theirs])?;
        checkout(&git, git.find_commit(id)?.as_object(), true)?;
        git.reference(&refname, id, true, "pull: Merge")?;
        Ok(Pulled::Merged { commits: behind })
    }

    /// Pushes the checked-out branch, never by force. A branch that's new to
    /// the server is followed from then on.
    pub fn push(&self, credential: Option<Credential>, transfer: Arc<Transfer>) -> Result<()> {
        let _guard = self.lock();
        let git = self.git()?;
        let branch = current_branch(&git)?
            .ok_or_else(|| Error::other("Switch to a branch before pushing."))?;
        if head_commit(&git)?.is_none() {
            return Err(Error::other("There's nothing to push yet. Commit first."));
        }
        let name = remote_name(&git, Some(&branch))?;
        let mut remote = git.find_remote(&name)?;
        if let Ok(Some(url)) = remote.pushurl() {
            check_url(url)?;
        }
        check_url(remote.url()?)?;
        let ours = format!("refs/heads/{branch}");
        // It can have another name on the server.
        let theirs = git
            .config()?
            .get_string(&format!("branch.{branch}.merge"))
            .unwrap_or_else(|_| ours.clone());
        let mut refused = None;
        let pushed = online(credential, transfer.clone(), || {
            let mut callbacks = RemoteCallbacks::new();
            callbacks
                .push_transfer_progress(|done, total, _| transfer.set(done, total))
                .push_update_reference(|_, problem| {
                    refused = problem.map(mergewell_model::plain_line);
                    Ok(())
                });
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            Ok(remote.push(&[format!("{ours}:{theirs}")], Some(&mut options))?)
        });
        match pushed {
            Err(Error::Git(e)) if e.code() == ErrorCode::NotFastForward => {
                return Err(Error::PullFirst);
            }
            done => done?,
        }
        if let Some(why) = refused {
            // Somebody pushed in between.
            if why.contains("fetch first") || why.contains("non-fast-forward") {
                return Err(Error::PullFirst);
            }
            return Err(Error::other(format!("The server refused the push: {why}")));
        }
        if upstream(&git, &branch).is_none() {
            let short = theirs.strip_prefix("refs/heads/").unwrap_or(&branch);
            git.find_branch(&branch, git2::BranchType::Local)?
                .set_upstream(Some(&format!("{name}/{short}")))?;
        }
        Ok(())
    }
}

fn fetch(git: &Repository, credential: Option<Credential>, transfer: Arc<Transfer>) -> Result<()> {
    let name = remote_name(git, current_branch(git)?.as_deref())?;
    let mut remote = git.find_remote(&name)?;
    check_url(remote.url()?)?;
    online(credential, transfer.clone(), || {
        Ok(remote.fetch(&[] as &[&str], Some(&mut fetch_options(&transfer)), None)?)
    })
}

fn conflicting(index: &git2::Index) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for conflict in index.conflicts()? {
        let conflict = conflict?;
        let side = conflict.our.or(conflict.their).or(conflict.ancestor);
        if let Some(entry) = side {
            paths.push(String::from_utf8_lossy(&entry.path).into_owned());
        }
    }
    paths.dedup();
    Ok(paths)
}
