#!/usr/bin/env bash
# Downloads the pinned AppImage packaging tools and verifies their SHA-256 digests.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
tools="$root/target/release-tools"
mkdir -p "$tools"

fetch() {
  local name=$1 url=$2 digest=$3
  local file="$tools/$name"
  if [[ ! -f $file ]] || ! printf '%s  %s\n' "$digest" "$file" | sha256sum --check --status -; then
    local part="$file.part"
    local headers=()
    if [[ $url == https://api.github.com/* ]]; then
      headers+=(-H "Accept: application/octet-stream")
      if [[ -n ${GITHUB_TOKEN:-} ]]; then
        headers+=(-H "Authorization: Bearer $GITHUB_TOKEN")
      fi
    fi
    rm -f "$part"
    curl --fail --silent --show-error --location --connect-timeout 15 --max-time 120 \
      "${headers[@]}" --output "$part" "$url"
    if ! printf '%s  %s\n' "$digest" "$part" | sha256sum --check --status -; then
      rm -f "$part"
      echo "$name: SHA-256 mismatch" >&2
      exit 1
    fi
    mv -f "$part" "$file"
  fi
  chmod +x "$file"
}

fetch appimagetool.AppImage \
  "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage" \
  "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
fetch runtime \
  "https://api.github.com/repos/AppImage/type2-runtime/releases/assets/657374641" \
  "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46"
