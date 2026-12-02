#!/usr/bin/env bash
set -euo pipefail

image=$(realpath -- "${1:?Usage: repair-appimage-icon.sh path/to/Tarab.AppImage}")
work=$(mktemp -d -- "$(dirname "$image")/.tarab-appimage.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT

cd "$work"
"$image" --appimage-extract >/dev/null
appdir="$work/squashfs-root"
icon="$appdir/.DirIcon"
if [[ -f "$icon" && -s "$icon" && $(realpath -- "$icon") == "$appdir/"* ]]; then
  exit 0
fi
if [[ ! -f "$appdir/Tarab.png" || ! -s "$appdir/Tarab.png" || -L "$appdir/Tarab.png" ]]; then
  echo "Tarab.png is missing from the AppImage root." >&2
  exit 1
fi
ln -sfn Tarab.png "$icon"

# Reuse the runtime and packaging tools from the Tauri bundle without downloading them again.
runtime_offset=$("$image" --appimage-offset)
[[ "$runtime_offset" =~ ^[0-9]+$ && "$runtime_offset" -gt 0 && "$runtime_offset" -lt $(stat -c %s "$image") ]]
head -c "$runtime_offset" "$image" > "$work/runtime"

arch=$(uname -m)
tools_dir="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"
mkdir "$work/tools"
cd "$work/tools"
if [[ -x "$tools_dir/linuxdeploy-plugin-appimage.AppImage" ]]; then
  "$tools_dir/linuxdeploy-plugin-appimage.AppImage" --appimage-extract >/dev/null
  export PATH="$work/tools/squashfs-root/usr/bin:$PATH"
  appimagetool="$work/tools/squashfs-root/usr/bin/appimagetool"
else
  "$tools_dir/linuxdeploy-$arch.AppImage" --appimage-extract >/dev/null
  appimagetool="$work/tools/squashfs-root/plugins/linuxdeploy-plugin-appimage/appimagetool-prefix/AppRun"
fi

repaired="$work/$(basename "$image")"
ARCH="$arch" "$appimagetool" --runtime-file "$work/runtime" "$appdir" "$repaired"
test -x "$repaired"
mkdir "$work/verify"
cd "$work/verify"
"$repaired" --appimage-extract .DirIcon >/dev/null
test "$(readlink squashfs-root/.DirIcon)" = Tarab.png
mv -f -- "$repaired" "$image"
