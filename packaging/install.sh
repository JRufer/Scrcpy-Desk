#!/usr/bin/env bash
# Install Scrcpy Desk for the current user from the release tarball.
# Puts the binary in ~/.local/bin and adds the app to your desktop menu.
set -euo pipefail
cd "$(dirname "$0")"
PREFIX="${PREFIX:-$HOME/.local}"
install -Dm755 scrcpy-desk "$PREFIX/bin/scrcpy-desk"
install -Dm644 icon-512.png "$PREFIX/share/icons/hicolor/512x512/apps/scrcpy-desk.png"
install -Dm644 icon.png "$PREFIX/share/icons/hicolor/256x256/apps/scrcpy-desk.png"
mkdir -p "$PREFIX/share/applications"
sed "s|^Exec=.*|Exec=$PREFIX/bin/scrcpy-desk|" scrcpy-desk.desktop \
  > "$PREFIX/share/applications/scrcpy-desk.desktop"
echo "Installed scrcpy-desk to $PREFIX/bin. It should now appear in your app menu."
case ":$PATH:" in *":$PREFIX/bin:"*) ;; *) echo "Note: $PREFIX/bin is not on your PATH." ;; esac
