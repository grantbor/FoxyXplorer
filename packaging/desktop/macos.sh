#!/usr/bin/env bash
# Package the two already built Slint targets with native macOS tools.
set -euo pipefail
version=${1:?version}
work=$(mktemp -d)
# macOS may resolve /var to /private/var when attaching an image.
work=$(cd "$work" && pwd -P)
mount="$work/mounted"
attached=false
cleanup() {
    local status=$?
    if [[ $attached == true ]] && ! hdiutil detach "$mount"; then
        echo "DMG detach failed. Temporary directory retained: $work" >&2
        exit 1
    fi
    # Never recursively remove the mount point, even after a partial attach.
    rm -rf "$work/volume" "$work/icon.iconset"
    if [[ -d "$mount" ]]; then rmdir "$mount"; fi
    rmdir "$work"
    exit "$status"
}
trap cleanup EXIT
app="$work/volume/FoxyXplorer.app"
res="$app/Contents/Resources"
bin="$app/Contents/MacOS/foxyxplorer"
mkdir -p "$res" "$app/Contents/MacOS" "$work/icon.iconset" dist
ln -s /Applications "$work/volume/Applications"
lipo -create target/{aarch64,x86_64}-apple-darwin/release/foxyxplorer -output "$bin"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" foxy/assets/icon.png --out "$work/icon.iconset/icon_${size}x$size.png" >/dev/null
    double=$((size*2))
    sips -z "$double" "$double" foxy/assets/icon.png --out "$work/icon.iconset/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns "$work/icon.iconset" -o "$res/foxyxplorer.icns"
cp LICENSE foxy-slint/ui/icons/LICENSE-* "$res/"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>FoxyXplorer</string>
  <key>CFBundleDisplayName</key><string>FoxyXplorer</string>
  <key>CFBundleIdentifier</key><string>org.grantbor.foxyxplorer</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>foxyxplorer</string>
  <key>CFBundleIconFile</key><string>foxyxplorer.icns</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>FoxyDrop and FoxySync exchange files with nearby devices on request.</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
# Local integrity signature only. No Developer ID or notarization.
codesign --force --sign - "$app"
dmg="$PWD/dist/FoxyXplorer-$version-universal.dmg"
hdiutil create -quiet -volname FoxyXplorer -srcfolder "$work/volume" -format UDZO "$dmg"
hdiutil verify "$dmg"
hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$dmg"
attached=true
installed="$mount/FoxyXplorer.app"
codesign --verify --strict --verbose "$installed"
lipo "$installed/Contents/MacOS/foxyxplorer" -verify_arch arm64 x86_64
test "$(plutil -extract CFBundleIdentifier raw "$installed/Contents/Info.plist")" = org.grantbor.foxyxplorer
test "$(plutil -extract CFBundleShortVersionString raw "$installed/Contents/Info.plist")" = "$version"
test -s "$installed/Contents/Resources/foxyxplorer.icns"
python3 packaging/desktop/candidate.py smoke "$installed/Contents/MacOS/foxyxplorer"
