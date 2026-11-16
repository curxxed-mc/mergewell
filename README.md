# Mergewell

A lightweight desktop Git client written in Rust, with built-in support for
**GitHub**, **GitLab** and **Codeberg** (plus Forgejo and Gitea).

> Early development. Works today: browse GitHub repos without cloning, clone,
> stage/commit/push, fetch/pull, branches, stash, commit history with diffs.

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

## Roadmap

Done:

- [x] Browse GitHub repos without cloning: files, README, commits, diffs
- [x] Clone, fetch, pull (fast-forward only), push
- [x] Commit history with per-file diffs, syntax highlighting, language breakdown
- [x] Stage / unstage, commit
- [x] Branches: switch, create, rename, delete (locally and on the remote)
- [x] Stash: when switching branches, manually, and a list of all stashes

Next:

- [ ] Auto-refresh when files change on disk
- [ ] Sign in: GitHub (device flow), GitLab and Codeberg (OAuth), tokens in the system keyring
- [ ] Browse GitLab and Codeberg/Forgejo repos (files, commits, diffs)
- [ ] Clone from your forge accounts
- [ ] Pull / merge requests
- [ ] Resolve merge conflicts
- [ ] Packaging: `.desktop` file, `.deb`, AppImage, Flatpak; CI builds
- [ ] Plugins: an embedded scripting language (Lua via `mlua`, or Rhai) for
      custom actions and integrations without recompiling

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
