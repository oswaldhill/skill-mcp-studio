#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 <tauri-seed-appimage> <output-appimage> <main-binary> <cli-binary>" >&2
}

if [ "$#" -ne 4 ]; then
  usage
  exit 2
fi

input="$(realpath "$1")"
[ -x "$input" ] || chmod +x "$input"
output_dir="$(dirname "$2")"
mkdir -p "$output_dir"
output="$(cd "$output_dir" && pwd)/$(basename "$2")"
main_binary="$(realpath "$3")"
cli_binary="$(realpath "$4")"
if [ ! -x "$main_binary" ]; then
  echo "main binary is not executable: $main_binary" >&2
  exit 1
fi
if [ ! -x "$cli_binary" ]; then
  echo "CLI binary is not executable: $cli_binary" >&2
  exit 1
fi
main_sha256="$(sha256sum "$main_binary" | awk '{print $1}')"
cli_sha256="$(sha256sum "$cli_binary" | awk '{print $1}')"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

offset="$("$input" --appimage-offset)"
case "$offset" in
  '' | *[!0-9]*)
    echo "invalid AppImage offset: $offset" >&2
    exit 1
    ;;
esac
magic="$(dd if="$input" bs=1 skip="$offset" count=4 status=none | tr -d '\000')"
if [ "$magic" != "hsqs" ]; then
  echo "no squashfs filesystem at AppImage offset $offset" >&2
  exit 1
fi

mkdir -p "$work/extract"
(
  cd "$work/extract"
  "$input" --appimage-extract >/dev/null
)
source_root="$work/extract/squashfs-root"
for path in \
  "$source_root/usr/bin/skill-mcp-studio" \
  "$source_root/usr/share/applications/skill-mcp-studio.desktop" \
  "$source_root/skill-mcp-studio.desktop" \
  "$source_root/skill-mcp-studio.png"; do
  if [ ! -e "$path" ]; then
    echo "missing AppImage payload: ${path#"$source_root"/}" >&2
    exit 1
  fi
done

# Tauri 2.12.2 always runs linuxdeploy-plugin-gtk and bundles GTK/WebKitGTK/GLib from
# the Ubuntu 22.04 build image. Rebuild only the application payload so the AppImage
# uses the target distribution's matching GTK/WebKitGTK/GLib packages.
appdir="$work/AppDir"
mkdir -p \
  "$appdir/usr/bin" \
  "$appdir/usr/lib/skill-mcp-studio/binaries" \
  "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons"
install -m 0755 "$main_binary" "$appdir/usr/bin/skill-mcp-studio"
install -m 0755 \
  "$cli_binary" \
  "$appdir/usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli"
cp -a \
  "$source_root/usr/share/applications/skill-mcp-studio.desktop" \
  "$appdir/usr/share/applications/"
if [ -d "$source_root/usr/share/icons" ]; then
  cp -a "$source_root/usr/share/icons/." "$appdir/usr/share/icons/"
fi
cp -a "$source_root/skill-mcp-studio.desktop" "$appdir/skill-mcp-studio.desktop"
cp -a "$source_root/skill-mcp-studio.png" "$appdir/skill-mcp-studio.png"
if [ -e "$source_root/.DirIcon" ] || [ -L "$source_root/.DirIcon" ]; then
  cp -a "$source_root/.DirIcon" "$appdir/.DirIcon"
else
  ln -s skill-mcp-studio.png "$appdir/.DirIcon"
fi

cat > "$appdir/AppRun" <<'APPRUN'
#!/bin/sh
set -eu
APPDIR="${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}"
export APPDIR
exec "$APPDIR/usr/bin/skill-mcp-studio" "$@"
APPRUN
chmod 0755 "$appdir/AppRun"

unexpected="$(find "$appdir/usr/lib" -mindepth 1 -maxdepth 1 ! -name skill-mcp-studio -print -quit)"
if [ -n "$unexpected" ]; then
  echo "unexpected bundled system library: $unexpected" >&2
  exit 1
fi

mksquashfs "$appdir" "$work/filesystem.squashfs" \
  -root-owned -noappend -comp zstd -b 131072 -no-xattrs \
  -mkfs-time 0 -all-time 0 -quiet
head -c "$offset" "$input" > "$work/output.AppImage"
cat "$work/filesystem.squashfs" >> "$work/output.AppImage"
chmod 0755 "$work/output.AppImage"

new_offset="$("$work/output.AppImage" --appimage-offset)"
if [ "$new_offset" != "$offset" ]; then
  echo "repacked AppImage offset changed: $new_offset != $offset" >&2
  exit 1
fi

mkdir -p "$work/verify"
(
  cd "$work/verify"
  "$work/output.AppImage" --appimage-extract >/dev/null
)
verify_root="$work/verify/squashfs-root"
test -x "$verify_root/usr/bin/skill-mcp-studio"
test -x "$verify_root/usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli"
test "$(sha256sum "$verify_root/usr/bin/skill-mcp-studio" | awk '{print $1}')" = "$main_sha256"
test "$(sha256sum "$verify_root/usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli" | awk '{print $1}')" = "$cli_sha256"
unexpected="$(find "$verify_root/usr/lib" -mindepth 1 -maxdepth 1 ! -name skill-mcp-studio -print -quit)"
if [ -n "$unexpected" ]; then
  echo "repacked AppImage still bundles system library: $unexpected" >&2
  exit 1
fi

mv "$work/output.AppImage" "$output"
