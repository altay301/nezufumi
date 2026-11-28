#!/bin/bash
# Installs the launcher entry and icon for the current user (no root needed).
# The entry starts the release binary of this checkout; run `cargo build --release` first.
set -euo pipefail
cd "$(dirname "$0")/.."
ID=io.github.altay301.Nezufumi
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$DATA/applications" "$DATA/icons"
cp -r data/icons/hicolor "$DATA/icons/"
sed "s|^Exec=.*|Exec=$PWD/target/release/nezufumi|" "data/$ID.desktop" > "$DATA/applications/$ID.desktop"
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -qtf "$DATA/icons/hicolor" || true
command -v update-desktop-database >/dev/null && update-desktop-database -q "$DATA/applications" || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
echo "installed $ID for $USER (icon + launcher)"
