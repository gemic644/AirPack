#!/usr/bin/env bash
# Builds the Arch Linux package in an Arch container and verifies installing it there.
set -euo pipefail

root="$(cd "$(dirname "$0")/../../.." && pwd)"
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
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "skipping Arch packaging for non-stable version $version"
  exit 0
fi
package="airpack-$version-1-$machine.pkg.tar.zst"

for binary in airpack airpack-app; do
  [[ -x $release_dir/$binary ]] || { echo "missing $release_dir/$binary" >&2; exit 1; }
done

mkdir -p "$dist"
workdir="$(mktemp -d)"
trap 'rm -rf -- "$workdir"' EXIT
install -m755 "$release_dir/airpack" "$release_dir/airpack-app" "$workdir/"
install -m644 release/linux/arch/PKGBUILD release/linux/airpack.desktop release/icons/airpack.png \
  LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md "$workdir/"
chmod -R a+rX "$workdir"

image=archlinux:base-devel
if ! docker image inspect "$image" >/dev/null 2>&1; then
  docker pull --quiet "$image" >/dev/null
fi
uid="$(id -u)"
gid="$(id -g)"
if ((uid == 0)); then
  # makepkg refuses to run as root; use an unprivileged uid in the container.
  uid=1000
  gid=1000
  chmod 777 "$workdir"
fi
docker run --rm --network none --user "$uid:$gid" \
  --env HOME=/work --env "AIRPACK_ARCH_VERSION=$version" --env PKGEXT=.pkg.tar.zst \
  --volume "$workdir:/work" --workdir /work "$image" \
  makepkg --nodeps --nosign
test -f "$workdir/$package"

# Install the package into a clean Arch container and check the installed files.
docker run --rm --volume "$workdir:/work:ro" "$image" bash -euc '
  pacman -Syu --noconfirm >/dev/null
  pacman -U --noconfirm "/work/$1" >/dev/null
  test "$(pacman -Q airpack)" = "airpack $2-1"
  test "$(airpack version)" = "AirPack $2"
  test -x /usr/bin/airpack-app
  test -f /usr/share/applications/airpack.desktop
  test -f /usr/share/icons/hicolor/256x256/apps/airpack.png
  test -f /usr/share/licenses/airpack/LICENSE-MIT
' bash "$package" "$version"

install -Dm644 "$workdir/$package" "$dist/$package"
ls -l "$dist/$package"
