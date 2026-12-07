#!/usr/bin/env bash
# Build the release binary and package it as a tarball, a .deb and an AppImage.
#
# Usage: packaging/build-release.sh VERSION [OUT_DIR]
#   VERSION  e.g. 0.1.7 (no leading "v")
#   OUT_DIR  where the packages go (default: dist)
#
# Needs cargo and dpkg-deb. The AppImage step needs appimagetool: point
# APPIMAGETOOL at it, or set SKIP_APPIMAGE=1 to leave the AppImage out.
set -euo pipefail

VERSION="${1:?usage: $0 VERSION [OUT_DIR]}"
OUT_DIR="${2:-dist}"
NAME=scrcpy-desk
ARCH=x86_64
ARCH_DEB=amd64

cd "$(dirname "$0")/.."
ROOT="$PWD"
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Stamp the version into Cargo.toml (first `version =` line is the package's)
# so `cargo` metadata and the packages agree.
sed -i "0,/^version = \".*\"/s//version = \"$VERSION\"/" Cargo.toml
# Lock file only changes for our own version; deps stay pinned.
cargo update --workspace --offline
cargo build --release --locked
BIN="$ROOT/target/release/$NAME"

# --- Tarball: binary, icons, launcher, readme, install script ----------------
TAR_NAME="$NAME-$VERSION-linux-$ARCH"
mkdir -p "$WORK/$TAR_NAME"
install -m755 "$BIN" "$WORK/$TAR_NAME/$NAME"
install -m644 assets/icon.png assets/icon-512.png "assets/$NAME.desktop" README.md "$WORK/$TAR_NAME/"
install -m755 packaging/install.sh "$WORK/$TAR_NAME/install.sh"
tar -C "$WORK" -czf "$OUT_DIR/$TAR_NAME.tar.gz" "$TAR_NAME"

# --- Debian package -----------------------------------------------------------
DEB="$WORK/deb"
install -Dm755 "$BIN" "$DEB/usr/bin/$NAME"
install -Dm644 "assets/$NAME.desktop" "$DEB/usr/share/applications/$NAME.desktop"
install -Dm644 assets/icon-512.png "$DEB/usr/share/icons/hicolor/512x512/apps/$NAME.png"
install -Dm644 assets/icon.png "$DEB/usr/share/icons/hicolor/256x256/apps/$NAME.png"
mkdir -p "$DEB/DEBIAN"
cat > "$DEB/DEBIAN/control" <<CONTROL
Package: $NAME
Version: $VERSION
Architecture: $ARCH_DEB
Maintainer: Scrcpy Desk maintainers <noreply@github.com>
Section: utils
Priority: optional
Installed-Size: $(du -sk "$DEB/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1, libxkbcommon-x11-0, libgl1, libegl1
Recommends: adb, scrcpy, libwayland-client0
Homepage: https://github.com/JRufer/Scrcpy-Desk
Description: Connect an Android device over USB or Wi-Fi and mirror it with scrcpy
 A small desktop front end for adb and scrcpy. It lists phones plugged in over
 USB, pairs and connects over Wi-Fi, and launches scrcpy to show the screen and
 play the sound.
CONTROL
dpkg-deb --root-owner-group --build "$DEB" "$OUT_DIR/${NAME}_${VERSION}_${ARCH_DEB}.deb"

# --- AppImage -----------------------------------------------------------------
if [ "${SKIP_APPIMAGE:-0}" != 1 ]; then
  : "${APPIMAGETOOL:?set APPIMAGETOOL to the appimagetool binary, or SKIP_APPIMAGE=1}"
  APPDIR="$WORK/$NAME.AppDir"
  install -Dm755 "$BIN" "$APPDIR/usr/bin/$NAME"
  install -Dm644 "assets/$NAME.desktop" "$APPDIR/usr/share/applications/$NAME.desktop"
  install -Dm644 assets/icon-512.png "$APPDIR/usr/share/icons/hicolor/512x512/apps/$NAME.png"
  cp "assets/$NAME.desktop" "$APPDIR/$NAME.desktop"
  cp assets/icon-512.png "$APPDIR/$NAME.png"
  ln -s "$NAME.png" "$APPDIR/.DirIcon"
  cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/scrcpy-desk" "$@"
APPRUN
  chmod 755 "$APPDIR/AppRun"
  # Extract-and-run so appimagetool works without FUSE (CI runners, containers).
  APPIMAGE_EXTRACT_AND_RUN=1 ARCH=$ARCH VERSION="$VERSION" \
    "$APPIMAGETOOL" --no-appstream "$APPDIR" "$OUT_DIR/$NAME-$VERSION-$ARCH.AppImage"
fi

cd "$OUT_DIR"
sha256sum -- "$TAR_NAME.tar.gz" "${NAME}_${VERSION}_${ARCH_DEB}.deb" $(ls -- *.AppImage 2>/dev/null) > SHA256SUMS
echo "Packages in $OUT_DIR:"
ls -l
