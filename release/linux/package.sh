#!/usr/bin/env bash
# Builds the Linux .deb and .AppImage packages from the release binaries.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
target="${1:-x86_64-unknown-linux-gnu}"
source release/linux/target.sh

release_dir="${AIRPACK_RELEASE_DIR:-$root/target/$target/release}"
if [[ ! -d $release_dir && $target == x86_64-unknown-linux-gnu ]]; then
  release_dir="$root/target/release"
fi
dist="${AIRPACK_DIST_DIR:-$root/dist}"
version="$("$release_dir/airpack" version | sed -n 's/^AirPack //p')"
[[ -n $version ]] || { echo "cannot read the AirPack version" >&2; exit 1; }
deb_version="${version//-/\~}"
stem="AirPack-$version-$platform"

for binary in airpack airpack-app; do
  [[ -x $release_dir/$binary ]] || { echo "missing $release_dir/$binary" >&2; exit 1; }
done

desktop-file-validate release/linux/airpack.desktop
mkdir -p "$dist"
workdir="$(mktemp -d)"
trap 'rm -rf -- "$workdir"' EXIT

# Debian package
deb="$workdir/deb"
mkdir -p "$deb/DEBIAN" \
  "$deb/usr/bin" \
  "$deb/usr/share/applications" \
  "$deb/usr/share/icons/hicolor/256x256/apps" \
  "$deb/usr/share/doc/airpack"
install -m755 "$release_dir/airpack" "$release_dir/airpack-app" "$deb/usr/bin/"
install -m644 release/linux/airpack.desktop "$deb/usr/share/applications/airpack.desktop"
install -m644 release/icons/airpack.png "$deb/usr/share/icons/hicolor/256x256/apps/airpack.png"
install -m644 LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md "$deb/usr/share/doc/airpack/"
installed_size="$(du -sk "$deb/usr" | cut -f1)"
glibc_floor="$(objdump -T "$release_dir/airpack" "$release_dir/airpack-app" \
  | grep -o 'GLIBC_[0-9.]*' | sed 's/^GLIBC_//' | sort -Vu | tail -n 1)"
[[ -n $glibc_floor ]] || glibc_floor=2.39
cat > "$deb/DEBIAN/control" <<EOF
Package: airpack
Version: $deb_version
Section: utils
Priority: optional
Architecture: $deb_arch
Maintainer: gemic644 <201257737+gemic644@users.noreply.github.com>
Installed-Size: $installed_size
Depends: libc6 (>= $glibc_floor), libgcc-s1, fontconfig, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxrandr2, libwayland-client0
Recommends: fonts-dejavu-core
Description: Archive manager and CLI with a native desktop interface
 AirPack creates, extracts, tests, updates and browses archives.
 It supports 7z, zip, tar and compressed streams, plus read-only RAR,
 ISO, CAB, RPM and CPIO.
EOF
dpkg-deb --root-owner-group --build "$deb" "$dist/$stem.deb"
dpkg-deb --contents "$dist/$stem.deb" >/dev/null
extract="$workdir/deb-extract"
dpkg-deb --extract "$dist/$stem.deb" "$extract"
test "$("$extract/usr/bin/airpack" version)" = "AirPack $version"
test -x "$extract/usr/bin/airpack-app"
test -f "$extract/usr/share/applications/airpack.desktop"

# AppImage
bash release/linux/download-tools.sh
tools="$root/target/release-tools"
appdir="$workdir/AirPack.AppDir"
mkdir -p "$appdir/usr/bin" \
  "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons/hicolor/256x256/apps"
install -m755 "$release_dir/airpack" "$release_dir/airpack-app" "$appdir/usr/bin/"
install -m755 release/linux/AppRun "$appdir/AppRun"
install -m644 release/linux/airpack.desktop "$appdir/airpack.desktop"
install -m644 release/linux/airpack.desktop "$appdir/usr/share/applications/airpack.desktop"
install -m644 release/icons/airpack.png "$appdir/airpack.png"
install -m644 release/icons/airpack.png "$appdir/usr/share/icons/hicolor/256x256/apps/airpack.png"
ln -s airpack.png "$appdir/.DirIcon"
appimage="$dist/$stem.AppImage"
rm -f "$appimage"
ARCH="$machine" APPIMAGE_EXTRACT_AND_RUN=1 "$tools/appimagetool.AppImage" \
  --appimage-extract-and-run --runtime-file "$tools/runtime" \
  "$appdir" "$appimage"

app_extract="$workdir/appimage"
mkdir -p "$app_extract"
(cd "$app_extract" && "$appimage" --appimage-extract >/dev/null 2>&1)
test -x "$app_extract/squashfs-root/usr/bin/airpack"
test -x "$app_extract/squashfs-root/usr/bin/airpack-app"
test "$("$app_extract/squashfs-root/usr/bin/airpack" version)" = "AirPack $version"
test -f "$app_extract/squashfs-root/usr/share/applications/airpack.desktop"
ls -l "$dist/$stem.deb" "$appimage"
