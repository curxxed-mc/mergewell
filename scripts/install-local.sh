#!/bin/sh
# Builds Mergewell and adds it to your desktop's application menu, for the
# current user only (no root needed). Run again to update.
set -eu
cd "$(dirname "$0")/.."

cargo install --locked --path crates/mergewell-app

bin="${CARGO_HOME:-$HOME/.cargo}/bin/mergewell"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
icons="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
mkdir -p "$apps" "$icons"

# Absolute path, so the menu entry works even if ~/.cargo/bin isn't on the
# desktop session's PATH.
sed "s|^Exec=mergewell|Exec=$bin|" packaging/mergewell.desktop > "$apps/mergewell.desktop"
cp packaging/mergewell.svg "$icons/mergewell.svg"

command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true

echo "Installed $bin and added Mergewell to the application menu."
