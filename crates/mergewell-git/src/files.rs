//! Reading and editing the files of a clone.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::{Error, LocalRepo, Result};

/// The biggest file to open for reading or editing.
pub(crate) const MAX_TEXT: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    Dir,
    /// Another repository inside this one. It isn't cloned.
    Submodule,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// With `\n` line endings, whatever the file has.
    Text(String),
    Binary,
    TooLarge(u64),
}

/// Joins a path from the repository to its folder. A cloned repository may
/// contain links to anywhere, so nothing goes through one: that would reach
/// the app's own files, or another repository.
pub(crate) fn inside(root: &Path, path: &str) -> Result<PathBuf> {
    let refuse = || Error::other(format!("\"{path}\" isn't a path in this repository."));
    if path.is_empty() || path.contains('\0') {
        return Err(refuse());
    }
    let mut full = root.to_path_buf();
    for part in Path::new(path).components() {
        let Component::Normal(name) = part else {
            return Err(refuse());
        };
        if name.eq_ignore_ascii_case(".git") {
            return Err(refuse());
        }
        full.push(name);
        if fs::symlink_metadata(&full).is_ok_and(|m| m.is_symlink()) {
            return Err(Error::other(format!(
                "\"{path}\" is a link, which this app doesn't open."
            )));
        }
    }
    Ok(full)
}

/// Whether every line ends in `\r\n`.
fn is_crlf(text: &str) -> bool {
    let breaks = text.matches('\n').count();
    breaks > 0 && text.matches("\r\n").count() == breaks
}

fn read(full: &Path, path: &str) -> Result<(Content, bool)> {
    let size = fs::metadata(full).map_err(Error::io(path))?.len();
    if size > MAX_TEXT {
        return Ok((Content::TooLarge(size), false));
    }
    let bytes = fs::read(full).map_err(Error::io(path))?;
    if bytes.contains(&0) {
        return Ok((Content::Binary, false));
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok((Content::Binary, false));
    };
    let crlf = is_crlf(&text);
    let text = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text
    };
    Ok((Content::Text(text), crlf))
}

impl LocalRepo {
    /// What's in a folder on disk (`""` for the top), folders first.
    pub fn folder(&self, path: &str) -> Result<Vec<Entry>> {
        let full = if path.is_empty() {
            self.dir().to_path_buf()
        } else {
            inside(self.dir(), path)?
        };
        let mut entries = Vec::new();
        for item in fs::read_dir(&full).map_err(Error::io(path))? {
            let item = item.map_err(Error::io(path))?;
            // Names that aren't UTF-8 can't be passed to the interface.
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if name == ".git" {
                continue;
            }
            // Of a link itself, not of what it points to.
            let about = item.metadata().map_err(Error::io(&name))?;
            let kind = match about.is_dir() {
                true if item.path().join(".git").exists() => EntryKind::Submodule,
                true => EntryKind::Dir,
                false => EntryKind::File,
            };
            entries.push(Entry {
                path: if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}/{name}")
                },
                name,
                kind,
                size: (kind == EntryKind::File).then_some(about.len()),
            });
        }
        entries.sort_by_cached_key(|e| (e.kind, e.name.to_lowercase(), e.name.clone()));
        Ok(entries)
    }

    pub fn file(&self, path: &str) -> Result<Content> {
        Ok(read(&inside(self.dir(), path)?, path)?.0)
    }

    /// Replaces a text file's content, keeping its line endings and mode.
    /// `seen` is the text the edit started from: if the file has changed
    /// since, it's left alone.
    pub fn save_file(&self, path: &str, seen: &str, text: &str) -> Result<()> {
        let _guard = self.lock();
        let full = inside(self.dir(), path)?;
        let (now, crlf) = read(&full, path)?;
        if now != Content::Text(seen.to_string()) {
            return Err(Error::other(format!(
                "{path} changed since you opened it. Copy your text, then open it again."
            )));
        }
        let text = if crlf {
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        self.replace(&full, path, &text)
    }

    /// Changes what's in a file, keeping its mode.
    pub(crate) fn replace(&self, full: &Path, path: &str, text: &str) -> Result<()> {
        // Written next to Git's own files and then moved, so being closed
        // halfway can't leave half a file.
        let draft = self.dir().join(".git").join("mergewell-draft");
        let mode = fs::metadata(full).map_err(Error::io(path))?.permissions();
        fs::write(&draft, text).map_err(Error::io(path))?;
        fs::set_permissions(&draft, mode).map_err(Error::io(path))?;
        fs::rename(&draft, full).map_err(Error::io(path))
    }

    /// Makes an empty file, and the folders it's in.
    pub fn create_file(&self, path: &str) -> Result<()> {
        let _guard = self.lock();
        let path = path.trim();
        let full = inside(self.dir(), path)?;
        if path.ends_with('/') {
            return Err(Error::other("Give the file a name."));
        }
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(Error::io(path))?;
        }
        // Fails if there's something there already.
        fs::File::create_new(&full)
            .map(drop)
            .map_err(Error::io(path))
    }

    pub fn delete_file(&self, path: &str) -> Result<()> {
        let _guard = self.lock();
        fs::remove_file(inside(self.dir(), path)?).map_err(Error::io(path))
    }
}
