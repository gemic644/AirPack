#!/usr/bin/env bash
# Runs the checks CI would run, including the Windows build under Wine.
set -euo pipefail
cd "$(dirname "$0")/.."

# The reference images were recorded in this zone, where the modified times are shown.
export TZ="${AIRPACK_TZ:-Asia/Shanghai}"

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

if rustup target list --installed | grep -q '^x86_64-pc-windows-gnu$'; then
    if command -v wine >/dev/null 2>&1; then
        echo "== Windows tests under Wine =="
        WINEDEBUG=-all cargo test --workspace --target x86_64-pc-windows-gnu
    else
        echo "wine is not installed; skipping the Windows test run" >&2
    fi
else
    echo "the x86_64-pc-windows-gnu target is not installed; skipping the Windows test run" >&2
fi
