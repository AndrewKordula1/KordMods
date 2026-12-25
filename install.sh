#!/bin/sh
# Install KordMods (GTK 4) for the current user — no sudo.
# Build first: cargo build --release
set -eu
cd "$(dirname "$0")"
PREFIX="${PREFIX:-$HOME/.local}"

if [ ! -x target/release/kordmods ]; then
    echo "No release binary. Run: cargo build --release" >&2
    exit 1
fi

mkdir -p "$PREFIX/bin" "$PREFIX/share/applications"
install -m 755 target/release/kordmods "$PREFIX/bin/kordmods"
# The launcher file carries the application ID: GNOME matches
# windows to launchers by it.
install -m 644 com.andrewkordula.kordmods.gtk.desktop \
    "$PREFIX/share/applications/com.andrewkordula.kordmods.gtk.desktop"

for size in 16x16 24x24 32x32 48x48 64x64 128x128 256x256 512x512; do
    mkdir -p "$PREFIX/share/icons/hicolor/$size/apps"
    install -m 644 "icons/hicolor/$size/apps/kordmods.png" \
        "$PREFIX/share/icons/hicolor/$size/apps/kordmods.png"
done

gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" 2>/dev/null || true
update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true

echo "Installed kordmods to $PREFIX/bin/kordmods"
