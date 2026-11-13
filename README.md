# Mergewell

A lightweight desktop Git client written in Rust, with built-in support for
**GitHub**, **GitLab** and **Codeberg** (plus Forgejo and Gitea).

> Early development. Currently opens a repository and shows its branch,
> detected forge, and changed files.

## Layout

| Crate | Purpose |
|---|---|
| `crates/mergewell-app` | The desktop app (binary `mergewell`), built with [iced](https://iced.rs). |
| `crates/mergewell-core` | Local Git operations. Reads via [gitoxide](https://github.com/GitoxideLabs/gitoxide); writes shell out to `git` so your config, credentials, SSH keys and hooks just work. |
| `crates/mergewell-forge` | The `Forge` trait and GitHub / GitLab / Forgejo backends, plus remote URL detection. |

## Building

Requires Rust (stable) and `git` on your `PATH`.

```bash
cargo run --release -- /path/to/repo   # defaults to the current directory
cargo test
```

## Roadmap

- [ ] Diff viewer
- [ ] Stage / unstage, commit
- [ ] Branches: switch, create, delete
- [ ] Fetch, pull, push
- [ ] History view
- [ ] Sign in: GitHub (device flow), GitLab and Codeberg (OAuth), tokens in the system keyring
- [ ] Clone from your forge accounts
- [ ] Pull / merge requests

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
