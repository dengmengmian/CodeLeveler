#!/bin/sh
# CodeLeveler one-line installer.
#
#   curl -fsSL https://raw.githubusercontent.com/dengmengmian/CodeLeveler/main/install.sh | sh
#
# Detects your platform, downloads the matching prebuilt `leveler` binary from
# the latest GitHub release, verifies its sha256, and installs it to
# ~/.local/bin (override with LEVELER_BIN_DIR). No Rust toolchain required.
#
# Windows: download the .zip from the releases page instead (see the README).
set -eu

REPO="dengmengmian/CodeLeveler"
BIN_DIR="${LEVELER_BIN_DIR:-$HOME/.local/bin}"

die() { echo "install: $*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

component=leveler-computer-use
case "$#:${1:-}" in
  0:) standalone=no ;;
  1:--computer-use-only) standalone=yes ;;
  *) die "usage: install.sh [--computer-use-only]" ;;
esac

have curl || die "curl is required"
have tar || die "tar is required"

os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
  Darwin)
    case "$arch" in
      arm64|aarch64) triple="aarch64-apple-darwin" ;;
      x86_64)        triple="x86_64-apple-darwin" ;;
      *) die "unsupported macOS arch: $arch (build from source: see README)" ;;
    esac ;;
  Linux)
    case "$arch" in
      x86_64) triple="x86_64-unknown-linux-gnu" ;;
      *) die "no prebuilt binary for linux/$arch; install with cargo (see README)" ;;
    esac ;;
  *) die "unsupported OS: $os; on Windows use the .zip from the releases page" ;;
esac

# Which release to install.
#
# `LEVELER_VERSION` pins one explicitly, and it is the ONLY way to reach a
# pre-release: GitHub's `releases/latest` returns the latest *stable* release
# and never a pre-release, which is exactly what keeps a beta off the machines
# of people who did not ask for it. Accepts `v0.1.0-beta.1` or `0.1.0-beta.1`.
if [ -n "${LEVELER_VERSION:-}" ]; then
  case "$LEVELER_VERSION" in
    v*) tag="$LEVELER_VERSION" ;;
    *)  tag="v$LEVELER_VERSION" ;;
  esac
  echo "Installing pinned version ${tag} ..."
else
  # Latest published stable release (drafts and pre-releases are not 'latest').
  tag="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | grep '"tag_name"' | head -1 | cut -d'"' -f4)"
  [ -n "$tag" ] || die "could not find a published release (is one published yet?)"
fi
ver="${tag#v}"

case "$tag" in
  *[!a-zA-Z0-9.+-]*) die "invalid release tag" ;;
  v[0-9]*) : ;;
  *) die "invalid release tag" ;;
esac
name="leveler-${tag}-${triple}"
if [ "$standalone" = yes ]; then
  name="$component-${tag}-${triple}"
fi
base="https://github.com/$REPO/releases/download/${tag}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# `.tar.xz` is the current release format. Releases published before the
# switch carry only `.tar.gz`, and `releases/latest` can still name one of
# them until the first xz release ships, so probe for the primary archive and
# fall back instead of turning a supported release into a 404.
ext="tar.xz"
echo "Downloading ${name}.${ext} ..."
if ! curl -fSL "${base}/${name}.${ext}" -o "$tmp/${name}.${ext}" 2>/dev/null; then
  ext="tar.gz"
  echo "Downloading ${name}.${ext} ..."
  curl -fSL "${base}/${name}.${ext}" -o "$tmp/${name}.${ext}" || die "download failed"
fi

# Verification is mandatory: never install an executable when its checksum is
# missing, malformed, or cannot be calculated on this host.
checksum="$tmp/${name}.${ext}.sha256"
curl -fsSL "${base}/${name}.${ext}.sha256" -o "$checksum" 2>/dev/null \
  || die "checksum download failed; refusing unverified install"
want="$(cut -d' ' -f1 "$checksum")"
case "$want" in
  ""|*[!0-9a-fA-F]*) die "invalid sha256 checksum file" ;;
esac
[ "${#want}" -eq 64 ] || die "invalid sha256 checksum file"
want="$(printf '%s' "$want" | tr 'A-F' 'a-f')"

if have shasum; then
  got="$(shasum -a 256 "$tmp/${name}.${ext}" | cut -d' ' -f1)" \
    || die "could not calculate sha256"
elif have sha256sum; then
  got="$(sha256sum "$tmp/${name}.${ext}" | cut -d' ' -f1)" \
    || die "could not calculate sha256"
else
  die "shasum or sha256sum is required; refusing unverified install"
fi
case "$got" in
  ""|*[!0-9a-fA-F]*) die "hash tool returned an invalid sha256" ;;
esac
[ "${#got}" -eq 64 ] || die "hash tool returned an invalid sha256"
got="$(printf '%s' "$got" | tr 'A-F' 'a-f')"
[ "$want" = "$got" ] || die "sha256 mismatch (want $want, got $got)"

# `-xf` auto-detects the format: GNU tar and macOS bsdtar both read xz.
tar -xf "$tmp/${name}.${ext}" -C "$tmp"
# Older releases have no component. Never report a standalone installation
# from an archive missing the requested binary.
payload="$tmp/$name"
files=""
if [ -e "$payload/$component" ] || [ -L "$payload/$component" ]; then
  files="$component"
elif [ "$standalone" = yes ]; then
  die "release $tag does not contain $component"
fi
if [ "$standalone" = no ]; then
  files="$files leveler"
fi
mkdir -p "$BIN_DIR"
# Stage on the destination filesystem. The CLI is the commit point.
stage="$BIN_DIR/.leveler-install"
mkdir -m 700 "$stage" || die "cannot start install transaction in $stage"
app_stage=""
app_pending=no
cleanup() {
  if [ "$app_pending" = yes ]; then
    if [ -e "$app_stage/previous.app" ]; then
      if [ -d "$app" ]; then
        mv "$app" "$app_stage/failed.app" || return 1
      fi
      mv "$app_stage/previous.app" "$app" || return 1
    elif [ ! -d "$app_stage/$companion" ] && [ -d "$app" ]; then
      mv "$app" "$app_stage/failed.app" || return 1
    fi
  fi
  if [ -n "$app_stage" ]; then rm -rf "$app_stage"; fi
  rm -rf "$stage" "$tmp"
}
trap cleanup EXIT
for exe in $files; do
  [ -f "$payload/$exe" ] && [ ! -L "$payload/$exe" ] || die "missing or invalid $exe"
  [ -s "$payload/$exe" ] || die "empty $exe"
  [ ! -d "$BIN_DIR/$exe" ] || die "destination is a directory: $exe"
  cp "$payload/$exe" "$stage/$exe"
  chmod +x "$stage/$exe"
done
if [ -f "$stage/$component" ]; then
  actual="$("$stage/$component" --version)" || die "could not verify $component version"
  [ "$actual" = "$component $ver" ] || die "$component version mismatch"
  if [ -e "$BIN_DIR/$component" ] || [ -L "$BIN_DIR/$component" ]; then
    [ -f "$BIN_DIR/$component" ] || [ -L "$BIN_DIR/$component" ] || die "invalid existing $component"
    cp -pP "$BIN_DIR/$component" "$stage/previous"
  fi
  companion="Leveler Companion.app"
  if [ "$os" = Darwin ] && [ -d "$payload/$companion" ]; then
    app="$HOME/Applications/$companion"
    mkdir -p "$HOME/Applications"
    [ ! -L "$app" ] || die "refusing to replace a linked Companion bundle"
    if [ -e "$app" ]; then
      [ "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = com.codeleveler.companion ] || die "unexpected app at $app"
    fi
    app_stage="$(mktemp -d "$HOME/Applications/.leveler-companion.XXXXXX")"
    ditto "$payload/$companion" "$app_stage/$companion"
    codesign --verify --strict --deep "$app_stage/$companion"
    [ -x "$app_stage/$companion/Contents/MacOS/leveler-helper" ] || die "missing Companion helper"
    [ "$("$app_stage/$companion/Contents/MacOS/leveler-desktop-host" --version)" = "$actual" ] || die "Companion version mismatch"
    app_pending=yes
    if [ -d "$app" ]; then mv "$app" "$app_stage/previous.app"; fi
    mv "$app_stage/$companion" "$app"
  fi
  mv "$stage/$component" "$BIN_DIR/$component"
fi
if [ "$standalone" = no ] && ! mv "$stage/leveler" "$BIN_DIR/leveler"; then
  if [ -e "$stage/previous" ] || [ -L "$stage/previous" ]; then
    if ! mv "$stage/previous" "$BIN_DIR/$component"; then
      trap 'rm -rf "$tmp"' EXIT
      die "rollback failed, previous component retained at $stage/previous"
    fi
  elif [ -f "$payload/$component" ]; then
    rm -f "$BIN_DIR/$component"
  fi
  die "could not replace leveler"
fi
if [ "$app_pending" = yes ]; then
  app_pending=no
  echo "Installed $companion -> $app"
fi
for exe in $files; do
  echo "Installed $exe ${ver} -> $BIN_DIR/$exe"
done
case ":$PATH:" in
  *":$BIN_DIR:"*) : ;;
  *) echo "Add $BIN_DIR to your PATH, e.g.:  export PATH=\"$BIN_DIR:\$PATH\"" ;;
esac
if [ "$standalone" = yes ]; then
  echo "Run '$component availability' to check desktop permissions."
else
  echo "Next: run 'leveler doctor' to check your setup."
fi
