#!/bin/sh
# One LaunchServices identity for notifications, Apple Events and desktop setup.
set -eu
desktop="${1:?desktop executable}"
app="${2:?output directory}/Leveler Companion.app"
version="${3:?version}"
case "${4:?target}" in
  aarch64-apple-darwin) arch=arm64 ;;
  x86_64-apple-darwin) arch=x86_64 ;;
  *) echo "Unsupported Companion target: $4" >&2; exit 1 ;;
esac
helper=domains/coding/leveler-os-helper/helper/macos
mkdir "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
sh packaging/scripts/build_macos_icon.sh "$app/Contents/Resources/CodeLeveler.icns"
cp "$desktop" "$app/Contents/MacOS/leveler-desktop-host"
swiftc -O -target "$arch-apple-macosx12.0" "$helper/main.swift" -o "$app/Contents/MacOS/leveler-helper"
plist="$app/Contents/Info.plist"
cp "$helper/Info.plist" "$plist"
# TCC grants belong to the signed main executable, not the nested helper.
plutil -replace CFBundleExecutable -string leveler-desktop-host "$plist"
plutil -replace CFBundleVersion -string "$version" "$plist"
plutil -replace CFBundleShortVersionString -string "$version" "$plist"
plutil -lint "$plist"
codesign --force --sign - "$app/Contents/MacOS/leveler-helper"
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"
codesign -dv "$app/Contents/MacOS/leveler-desktop-host" 2>&1 | grep -qx 'Identifier=com.codeleveler.companion'
