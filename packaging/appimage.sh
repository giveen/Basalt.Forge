#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/AppDir"
install -Dm755 target/release/basalt-forge "$app/AppRun"
cp packaging/basalt-forge.{desktop,png,svg} "$app/"
ln -s basalt-forge.png "$app/.DirIcon"

# Pin the static Type 2 runtime by asset ID and verify before use.
curl -fsSL --retry 3 -H 'Accept: application/octet-stream' \
    https://api.github.com/repos/AppImage/type2-runtime/releases/assets/657374641 \
    -o "$stage/runtime"
echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $stage/runtime" | sha256sum -c -
mksquashfs "$app" "$stage/fs" -root-owned -noappend -comp zstd -no-progress
cat "$stage/runtime" "$stage/fs" > "$stage/Forge.AppImage"
chmod +x "$stage/Forge.AppImage"
(cd "$stage" && ./Forge.AppImage --appimage-extract && cmp AppDir/AppRun squashfs-root/AppRun)
mv "$stage/Forge.AppImage" target/Basalt-Forge-x86_64.AppImage
