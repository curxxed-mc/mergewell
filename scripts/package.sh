#!/bin/sh
# Builds dist/mergewell_<version>_amd64.deb and dist/Mergewell-<version>-x86_64.AppImage.
# Needs dpkg-deb; downloads appimagetool (pinned, checksummed) into target/.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --locked -p mergewell-app

rm -rf dist target/package
mkdir -p dist target/package
root="target/package/root"
install -Dm755 target/release/mergewell "$root/usr/bin/mergewell"
install -Dm644 packaging/mergewell.desktop "$root/usr/share/applications/mergewell.desktop"
install -Dm644 packaging/mergewell.svg "$root/usr/share/icons/hicolor/scalable/apps/mergewell.svg"

# --- .deb -------------------------------------------------------------------
deb="target/package/deb"
cp -a "$root" "$deb"
install -Dm644 LICENSE "$deb/usr/share/doc/mergewell/copyright"
mkdir "$deb/DEBIAN"
# Window libraries are loaded at runtime, so they're named by hand here. The
# libc minimum is the newest glibc symbol the binary uses.
glibc=$(objdump -T target/release/mergewell | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
cat > "$deb/DEBIAN/control" <<CONTROL
Package: mergewell
Version: $version
Architecture: amd64
Maintainer: curxxed <123810126+curxxed-mc@users.noreply.github.com>
Section: vcs
Priority: optional
Homepage: https://github.com/curxxed-mc/mergewell
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: libc6 (>= $glibc), libgcc-s1, git, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, libx11-xcb1, libxcursor1, libxi6
Recommends: libvulkan1, libgl1
Description: Lightweight Git client for GitHub, GitLab and Codeberg
 Stage, commit, resolve conflicts, and review and merge pull requests.
CONTROL
dpkg-deb --root-owner-group --build "$deb" "dist/mergewell_${version}_amd64.deb"

# --- AppImage ---------------------------------------------------------------
fetch() { # fetch url sha256 file
  [ -f "$3" ] || curl -sSfL "$1" -o "$3"
  echo "$2  $3" | sha256sum -c --quiet
}
tool=target/appimagetool
runtime=target/appimage-runtime
fetch https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
  ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 "$tool"
fetch https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
  2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d "$runtime"
chmod +x "$tool"
app="target/package/AppDir"
cp -a "$root" "$app"
cp packaging/mergewell.desktop packaging/mergewell.svg "$app/"
ln -s usr/bin/mergewell "$app/AppRun"
# Extract instead of mounting, so no FUSE is needed to build.
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream --runtime-file "$runtime" \
  "$app" "dist/Mergewell-$version-x86_64.AppImage"

(cd dist && sha256sum ./*.deb ./*.AppImage > SHA256SUMS)
ls -lh dist
