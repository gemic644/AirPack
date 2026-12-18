#!/usr/bin/env bash
# Builds the RPM package from the release binaries and checks its contents.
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
rpm_version="${version//-/\~}"
stem="AirPack-$version-$platform"

for binary in airpack airpack-app; do
  [[ -x $release_dir/$binary ]] || { echo "missing $release_dir/$binary" >&2; exit 1; }
done

mkdir -p "$dist"
workdir="$(mktemp -d)"
trap 'rm -rf -- "$workdir"' EXIT
files="$workdir/files"
mkdir -p "$files"
install -m755 "$release_dir/airpack" "$release_dir/airpack-app" "$files/"
install -m644 release/linux/airpack.desktop release/icons/airpack.png \
  LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md "$files/"

rpmbuild -bb --quiet \
  --define "_topdir $workdir/rpmbuild" \
  --define "airpack_version $rpm_version" \
  --define "airpack_files $files" \
  release/linux/rpm/airpack.spec
built=("$workdir"/rpmbuild/RPMS/*/airpack-*.rpm)
((${#built[@]} == 1)) || { echo "expected one RPM, found ${#built[@]}" >&2; exit 1; }
package="$dist/$stem.rpm"
install -Dm644 "${built[0]}" "$package"

test "$(rpm -qp --queryformat '%{VERSION}' "$package")" = "$rpm_version"
verify="$workdir/verify"
mkdir -p "$verify"
(cd "$verify" && rpm2cpio "$package" | cpio -idm --quiet)
test -x "$verify/usr/bin/airpack"
test -x "$verify/usr/bin/airpack-app"
test "$("$verify/usr/bin/airpack" version)" = "AirPack $version"
test -f "$verify/usr/share/applications/airpack.desktop"
ls -l "$package"
