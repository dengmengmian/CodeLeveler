#!/bin/sh
# Both archives must contain the same build. Run from the source tree root.
set -eu
source_dir="${1:?directory containing both executables}"
destination="${2:?archive directory}"
version="${3:?version without v}"
target="${4:?target triple}"
for product in leveler leveler-computer-use; do
  name="$product-v$version-$target"
  payload="$destination/$name"
  mkdir -p "$destination"
  mkdir "$payload"
  cp "$source_dir/leveler-computer-use" "$payload/"
  test -x "$payload/leveler-computer-use"
  cp vendor/cua-driver/LICENSE.md vendor/cua-driver/THIRD_PARTY_NOTICES.md "$payload/"
  if [ "$product" = leveler ]; then
    cp "$source_dir/leveler" README.md LICENSE-APACHE "$payload/"
    test -x "$payload/leveler"
  else
    cp products/leveler-computer-use/README.md LICENSE-APACHE "$payload/"
  fi
  case "$target" in
    *-apple-darwin)
      sh packaging/scripts/package_companion.sh "$source_dir/leveler-computer-use" "$payload" "$version" "$target"
      ;;
  esac
  # The updater rejects duplicate executable names anywhere in the archive.
  if [ "$(find "$payload" -name leveler-computer-use -type f | wc -l)" -ne 1 ]; then
    echo "Expected a single leveler-computer-use in $name" >&2
    exit 1
  fi
  (
    cd "$destination"
    # macOS bsdtar otherwise stores extended attributes as AppleDouble `._*`
    # members; the archives must carry only the named payload files.
    COPYFILE_DISABLE=1 tar -caf "$name.tar.xz" "$name"
    shasum -a 256 "$name.tar.xz" >"$name.tar.xz.sha256"
    if [ "$product" = leveler ]; then
      COPYFILE_DISABLE=1 tar -czf "$name.tar.gz" "$name"
      shasum -a 256 "$name.tar.gz" >"$name.tar.gz.sha256"
    fi
  )
done
