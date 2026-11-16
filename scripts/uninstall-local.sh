#!/bin/sh
# Removes what install-local.sh added.
set -eu
data="${XDG_DATA_HOME:-$HOME/.local/share}"
cargo uninstall mergewell-app 2>/dev/null || true
rm -f "$data/applications/mergewell.desktop" "$data/icons/hicolor/scalable/apps/mergewell.svg"
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
echo "Mergewell removed from the application menu."
