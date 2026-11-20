//! Small bits of app state kept between runs: recently opened repositories
//! and the chosen theme.
//! Stored in `~/.config/mergewell/state.json`; a missing or broken file
//! just means no history.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MAX_RECENT: usize = 10;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppState {
    /// Working directories of repos opened on disk, most recent first.
    #[serde(default)]
    pub recent_repos: Vec<PathBuf>,
    /// The chosen theme's name; `None` follows the system's light/dark mode.
    #[serde(default)]
    pub theme: Option<String>,
    /// The code colour scheme; `None` matches the app theme.
    #[serde(default)]
    pub code_theme: Option<String>,
    #[serde(skip)]
    path: PathBuf,
}

impl AppState {
    /// `~/.config/mergewell/state.json` (or under `$XDG_CONFIG_HOME`).
    pub fn default_path() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("mergewell")
            .join("state.json")
    }

    pub fn load(path: PathBuf) -> Self {
        let mut state: AppState = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        state.path = path;
        state
    }

    /// Moves `repo` to the front of the recent list and saves.
    pub fn remember(&mut self, repo: &Path) {
        self.recent_repos.retain(|p| p != repo);
        self.recent_repos.insert(0, repo.to_path_buf());
        self.recent_repos.truncate(MAX_RECENT);
        self.save();
    }

    pub fn set_theme(&mut self, theme: Option<String>) {
        self.theme = theme;
        self.save();
    }

    pub fn set_code_theme(&mut self, scheme: Option<String>) {
        self.code_theme = scheme;
        self.save();
    }

    pub fn clear_recent(&mut self) {
        self.recent_repos.clear();
        self.save();
    }

    /// Recent repos whose folders still exist.
    pub fn existing_recent(&self) -> impl Iterator<Item = &PathBuf> {
        self.recent_repos.iter().filter(|p| p.join(".git").exists())
    }

    /// Best effort: losing the history isn't worth an error message.
    fn save(&self) {
        let Some(dir) = self.path.parent() else {
            return;
        };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let Ok(json) = serde_json::to_vec_pretty(self) else {
            return;
        };
        // Write then rename, so a crash can't leave a half-written file.
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mergewell-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remembers_most_recent_first_without_duplicates() {
        let dir = temp_dir("recent");
        let path = dir.join("state.json");
        let mut s = AppState::load(path.clone());
        assert!(s.recent_repos.is_empty());
        for name in ["a", "b", "a"] {
            s.remember(&dir.join(name));
        }
        assert_eq!(s.recent_repos, [dir.join("a"), dir.join("b")]);
        // Persisted.
        assert_eq!(AppState::load(path.clone()).recent_repos, s.recent_repos);
        for i in 0..20 {
            s.remember(&dir.join(format!("r{i}")));
        }
        assert_eq!(s.recent_repos.len(), MAX_RECENT);
        assert_eq!(s.recent_repos[0], dir.join("r19"));
        s.clear_recent();
        assert!(AppState::load(path).recent_repos.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembers_theme() {
        let dir = temp_dir("theme");
        let path = dir.join("state.json");
        let mut s = AppState::load(path.clone());
        assert_eq!(s.theme, None);
        s.remember(&dir.join("repo"));
        s.set_theme(Some("Nord".into()));
        let loaded = AppState::load(path.clone());
        assert_eq!(loaded.theme.as_deref(), Some("Nord"));
        assert_eq!(loaded.recent_repos, [dir.join("repo")]);
        s.set_code_theme(Some("InspiredGitHub".into()));
        assert_eq!(
            AppState::load(path.clone()).code_theme.as_deref(),
            Some("InspiredGitHub")
        );
        s.set_theme(None);
        assert_eq!(AppState::load(path).theme, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_or_missing_file_means_no_history() {
        let dir = temp_dir("broken");
        let path = dir.join("state.json");
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(AppState::load(path).recent_repos.is_empty());
        assert!(
            AppState::load(dir.join("missing.json"))
                .recent_repos
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_existing_repos_are_offered() {
        let dir = temp_dir("existing");
        std::fs::create_dir_all(dir.join("real/.git")).unwrap();
        let mut s = AppState::load(dir.join("state.json"));
        s.remember(&dir.join("gone"));
        s.remember(&dir.join("real"));
        let offered: Vec<_> = s.existing_recent().cloned().collect();
        assert_eq!(offered, [dir.join("real")]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
