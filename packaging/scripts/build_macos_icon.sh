#!/bin/sh
# Use the desktop artwork at each native resolution for all macOS bundles.
set -eu
brand="$(dirname "$0")/../../assets/brand"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
icons="$tmp/CodeLeveler.iconset"
mkdir "$icons"
for size in 16 32 128 256 512; do
  cp "$brand/codeleveler-desktop-icon-$size.png" "$icons/icon_${size}x${size}.png"
  cp "$brand/codeleveler-desktop-icon-$((size * 2)).png" "$icons/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$icons" -o "$1"
