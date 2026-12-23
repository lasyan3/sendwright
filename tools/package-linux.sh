#!/usr/bin/env bash
# Packages target/release/sendwright as an AppImage and a .tar.gz, in dist/.
# Needs curl, rsvg-convert and desktop-file-validate.
set -euo pipefail
cd "$(dirname "$0")/.."

TOOL_URL=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
TOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
# Placed at the start of the AppImage; statically linked, so users do not need libfuse2.
RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

binary=${CARGO_TARGET_DIR:-target}/release/sendwright
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
name=sendwright-v$version-linux-x64
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

desktop-file-validate assets/linux/sendwright.desktop

# Same tree for both: the archive can be unpacked over ~/.local or /usr/local.
root=$work/$name
install -Dm755 "$binary" "$root/bin/sendwright"
install -Dm644 assets/linux/sendwright.desktop -t "$root/share/applications"
install -Dm644 assets/icon/icon.svg "$root/share/icons/hicolor/scalable/apps/sendwright.svg"
mkdir -p "$root/share/icons/hicolor/256x256/apps"
rsvg-convert -w 256 -h 256 assets/icon/icon.svg -o "$root/share/icons/hicolor/256x256/apps/sendwright.png"
install -Dm644 LICENSE NOTICE THIRD-PARTY-LICENSES.txt -t "$root/share/doc/sendwright"
tar -C "$work" --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"

app=$work/AppDir
mkdir "$app"
cp -r "$root" "$app/usr"
ln -s usr/bin/sendwright "$app/AppRun"
ln -s usr/share/applications/sendwright.desktop "$app/sendwright.desktop"
ln -s usr/share/icons/hicolor/256x256/apps/sendwright.png "$app/sendwright.png"
ln -s sendwright.png "$app/.DirIcon"

fetch() { # url sha256 file
  curl -fsSL --retry 3 -o "$3" "$1"
  echo "$2  $3" | sha256sum --check --quiet
}
fetch "$TOOL_URL" "$TOOL_SHA256" "$work/appimagetool"
fetch "$RUNTIME_URL" "$RUNTIME_SHA256" "$work/runtime"
chmod +x "$work/appimagetool"
# Extracted rather than mounted: the build machine may not have FUSE.
ARCH=x86_64 "$work/appimagetool" --appimage-extract-and-run --no-appstream --runtime-file "$work/runtime" \
  "$app" "dist/$name.AppImage"

ls -l dist
