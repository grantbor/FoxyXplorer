#!/usr/bin/env bash
# Run from the workspace root with a prebuilt Slint binary.
set -euo pipefail
platform=${1:?linux or arch}
version=${2:?version}
out=$PWD/dist
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
app="$work/AppDir"
bin=foxyxplorer
install -Dm755 target/release/foxyxplorer "$app/usr/bin/$bin"
icon=usr/share/icons/hicolor/256x256/apps/foxyxplorer.png
desktop=usr/share/applications/foxyxplorer.desktop
install -Dm644 foxy/assets/icon.png "$app/$icon"
install -Dm644 packaging/desktop/foxyxplorer.desktop "$app/$desktop"
desktop-file-validate "$app/$desktop"
install -Dm644 -t "$app/usr/share/licenses/foxyxplorer" LICENSE foxy-slint/ui/icons/LICENSE-*
if [[ $platform == arch ]]; then
    # Only the staged files enter the packaging container. No sources, keys or Rust.
    cp packaging/desktop/PKGBUILD.in "$work/PKGBUILD"
    sed -i "s/^pkgver=.*/pkgver=${version//-/.}/" "$work/PKGBUILD"
    docker run --rm -v "$work:/stage" archlinux:base bash -euc '
        pacman -Syu --noconfirm --needed base-devel
        useradd -m builder
        cp -R /stage/AppDir /stage/PKGBUILD /home/builder/
        cd /home/builder
        chown -R builder:builder AppDir PKGBUILD
        runuser -u builder -- makepkg --nodeps --noconfirm
        pacman -U --noconfirm ./*.pkg.tar.zst
        foxyxplorer --version
        cmp /usr/bin/foxyxplorer AppDir/usr/bin/foxyxplorer
        cp ./*.pkg.tar.zst /stage/
        pacman -R --noconfirm foxyxplorer
        test ! -e /usr/bin/foxyxplorer
    '
    cp "$work"/*.pkg.tar.zst "$out/"
    exit
fi
[[ $platform == linux ]]
ln -s "usr/bin/$bin" "$app/AppRun"
ln -s "$icon" "$app/foxyxplorer.png"
ln -s "$desktop" "$app/foxyxplorer.desktop"
ln -s foxyxplorer.png "$app/.DirIcon"

# Use the host's D-Bus, fontconfig and graphics stack on both Wayland and X11.
tools=${APPIMAGE_TOOLS_DIR:-$work}
fetch() {
    local tool=$1 release=$2 file=$3 digest=$4
    if [[ ! -f $tools/$file ]]; then
        curl --fail --location --retry 3 "https://github.com/AppImage/$tool/releases/download/$release/$file" -o "$tools/$file"
    fi
    echo "$digest  $tools/$file" | sha256sum --check
}
fetch appimagetool 1.9.1 appimagetool-x86_64.AppImage ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
fetch type2-runtime 20251108 runtime-x86_64 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
tool="$tools/appimagetool-x86_64.AppImage"
chmod +x "$tool"
image="$out/FoxyXplorer-$version-x86_64.AppImage"
ARCH=x86_64 "$tool" --appimage-extract-and-run --runtime-file "$tools/runtime-x86_64" "$app" "$image"
chmod +x "$image"
(cd "$work" && "$image" --appimage-extract >/dev/null)
cmp target/release/foxyxplorer "$work/squashfs-root/usr/bin/$bin"
