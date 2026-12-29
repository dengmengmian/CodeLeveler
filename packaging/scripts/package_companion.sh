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
# macOS TCC stores the designated requirement of the app that was granted a
# permission. An ad-hoc signature's requirement is its cdhash, so every update
# changes the code requirement and the user's existing Accessibility / Screen
# Recording grants stop matching (System Settings may still list the app).
# Sign with a stable identity (for example a Developer ID Application
# certificate) to keep grants valid across updates. Default stays ad-hoc for
# local test builds without a signing identity.
identity="${LEVELER_CODESIGN_IDENTITY:--}"
codesign --force --sign "$identity" "$app/Contents/MacOS/leveler-helper"
codesign --force --sign "$identity" "$app"
codesign --verify --strict --deep "$app"
codesign -dv "$app/Contents/MacOS/leveler-desktop-host" 2>&1 | grep -qx 'Identifier=com.codeleveler.companion'
if [ "$identity" = "-" ]; then
  echo "package_companion: ad-hoc signed (set LEVELER_CODESIGN_IDENTITY for grants that survive updates)" >&2
fi
