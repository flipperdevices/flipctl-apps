#!/bin/sh
# Regenerate THIRD-PARTY-LICENSES.md for each app under apps/: the license attribution
# for every crate its bundle links, framework included, from its own Cargo.lock.
#
# Run this whenever an app's dependencies change. Requires `cargo-about`:
#     cargo install cargo-about --features cli
#
# Config lives in about.toml (accepted licenses, target, dev-dep exclusion) and
# the output layout in about.hbs.
set -eu

cd "$(dirname "$0")/.."

if ! cargo about --version >/dev/null 2>&1; then
    echo "error: cargo-about not found, install with:" >&2
    echo "    cargo install cargo-about --features cli" >&2
    exit 1
fi

# --fail: error out if any linked crate uses a license not in about.toml's
# `accepted` list, so a new dependency can never silently ship unlicensed.
for app in apps/*/Cargo.toml; do
    out="$(dirname "$app")/THIRD-PARTY-LICENSES.md"
    cargo about generate --fail --manifest-path "$app" -c about.toml about.hbs -o "$out"
    echo "wrote $out"
done
