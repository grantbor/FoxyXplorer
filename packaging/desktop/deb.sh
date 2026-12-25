#!/usr/bin/env bash
# Run from the workspace root with a prebuilt production binary.
# Builds a Debian package with the same layout as the AppImage staging.
set -euo pipefail
version=${1:?version}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p dist
install -Dm755 target/release/foxyxplorer "$stage/usr/bin/foxyxplorer"
icon=usr/share/icons/hicolor/256x256/apps/foxyxplorer.png
desktop=usr/share/applications/foxyxplorer.desktop
install -Dm644 foxy/assets/icon.png "$stage/$icon"
install -Dm644 packaging/desktop/foxyxplorer.desktop "$stage/$desktop"
desktop-file-validate "$stage/$desktop"
install -Dm644 -t "$stage/usr/share/licenses/foxyxplorer" LICENSE foxy-slint/ui/icons/LICENSE-*
mkdir -p "$stage/DEBIAN"
# Runtime libraries mirror the ones linux-deps.sh provides for building;
# re-check with ldd when the graphics stack changes.
cat > "$stage/DEBIAN/control" <<EOF
Package: foxyxplorer
Version: ${version}
Section: utils
Priority: optional
Architecture: amd64
Depends: libc6, libx11-6, libxcb1, libxkbcommon0, libfontconfig1, libgl1, libdbus-1-3
Maintainer: Grant Borodin
Description: FoxyXplorer — картографическое приложение для локальных задач
 и поисково-спасательных работ. Локальные карты OZF2 и Garmin IMG,
 онлайн-подложки, треки, точки и области, обмен по локальной сети.
EOF
dpkg-deb --build --root-owner-group "$stage" "dist/foxyxplorer_${version}_amd64.deb"