# Mergewell

[![CI](https://github.com/curxxed-mc/mergewell/actions/workflows/ci.yml/badge.svg)](https://github.com/curxxed-mc/mergewell/actions/workflows/ci.yml)

A lightweight desktop Git client written in Rust, with built-in support for
**GitHub**, **GitLab** and **Codeberg** (plus Forgejo and Gitea).

> Early development. Works today: browse GitHub, GitLab and Codeberg repos
> without cloning, sign in, clone, stage/commit/push, fetch/pull, branches,
> stash, commit history with diffs, and pull/merge requests.

## Layout

| Crate | Purpose |
|---|---|
| `crates/mergewell-app` | The desktop app (binary `mergewell`), built with [iced](https://iced.rs). |
| `crates/mergewell-core` | Local Git operations. Reads via [gitoxide](https://github.com/GitoxideLabs/gitoxide); writes shell out to `git` so your config, credentials, SSH keys and hooks just work. |
| `crates/mergewell-forge` | The `Forge` trait and GitHub / GitLab / Forgejo backends, plus remote URL detection. |

## Building

Requires Rust (stable) and `git` on your `PATH`.

```bash
cargo run --release -- /path/to/repo            # open a repo on disk
cargo run --release -- github.com/owner/repo     # browse without cloning
cargo test
```

## Installing (current user)

```bash
scripts/install-local.sh     # builds, installs to ~/.cargo/bin, adds a menu entry
scripts/uninstall-local.sh   # removes both
```

Mergewell then shows up in your application menu (KDE, GNOME, etc.).

## Roadmap

Done:

- [x] Browse GitHub repos without cloning: files, README, commits, diffs
- [x] Clone, fetch, pull (fast-forward only), push
- [x] Commit history with per-file diffs, syntax highlighting, language breakdown
- [x] Stage / unstage, commit
- [x] Branches: switch, create, rename, delete (locally and on the remote)
- [x] Stash: when switching branches, manually, and a list of all stashes
- [x] Auto-refresh when files change on disk
- [x] Application menu entry and icon
- [x] Sign in to GitHub, GitLab and Codeberg (browser sign-in or tokens);
      tokens in the system keyring, with a private file as fallback
- [x] Browse GitLab and Codeberg/Forgejo repos (files, commits, diffs)
- [x] Git over HTTPS using your signed-in accounts
- [x] Pull / merge requests: list, view, create, mark ready, merge, close
- [x] Recently opened repos; reopens the last one on launch
- [x] Searchable branch pickers, with site-wide search on big repos
- [x] Clone from your forge accounts: list every repo you can reach, filter, browse or clone
- [x] Themes: 22 built-in themes or follow the system's light/dark mode
- [x] Code colours: 29 schemes on any theme, with automatic contrast fixing

Next:

- [ ] Resolve merge conflicts
- [ ] Packaging: `.deb`, AppImage, Flatpak; CI builds
- [ ] Plugins: an embedded scripting language (Lua via `mlua`, or Rhai) for
      custom actions and integrations without recompiling

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
