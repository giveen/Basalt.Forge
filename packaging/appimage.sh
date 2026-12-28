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
arch=$(uname -m)
case "$arch" in
    x86_64)
        asset=657374641
        digest=617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46 ;;
    aarch64)
        asset=657373827
        digest=9a72a744d221576c9347ec074243acc5c3c7568896b12714e0e82e9f0bf47900 ;;
    *) echo "Unsupported Linux architecture $arch" >&2; exit 1 ;;
esac
curl -fsSL --retry 3 -H 'Accept: application/octet-stream' \
    "https://api.github.com/repos/AppImage/type2-runtime/releases/assets/$asset" \
    -o "$stage/runtime"
echo "$digest  $stage/runtime" | sha256sum -c -
mksquashfs "$app" "$stage/fs" -root-owned -noappend -comp zstd -no-progress
cat "$stage/runtime" "$stage/fs" > "$stage/Forge.AppImage"
chmod +x "$stage/Forge.AppImage"
(cd "$stage" && ./Forge.AppImage --appimage-extract && cmp AppDir/AppRun squashfs-root/AppRun)
mv "$stage/Forge.AppImage" "target/Basalt-Forge-$arch.AppImage"
