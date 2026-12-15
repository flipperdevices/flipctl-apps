#!/bin/sh
# Everything CI runs for the apps.
set -e

echo "== the app bundler =="
# The runtimes copy the framework's font tables, so the check that they still match
# reads the framework at the revision the runtimes pin.
FLIPCTL_FRAMEWORK=$(tools/appimage/build.sh --framework apps/python-runtime)
FLIPCTL_FRAMEWORK=$FLIPCTL_FRAMEWORK python3 -m unittest discover -q -s tools/appimage -p 'test_*.py'

if command -v shellcheck >/dev/null 2>&1; then
    # Two lines, not `check && echo`: set -e does not fire for a command that is not
    # the last in an AND-OR list, so that form swallows a failing check.
    shellcheck ci/test.sh scripts/*.sh tools/appimage/*.sh tools/appimage/AppRun.in
    echo "shellcheck: clean"
else
    echo "shellcheck: skipped"
fi

# Both of these need a tool that is not part of the build, so they say what is
# missing rather than failing the suite on a machine that has not installed it.
echo "== licensing =="
if command -v reuse >/dev/null 2>&1; then
    reuse lint --quiet
    echo "REUSE: compliant"
else
    echo "REUSE: skipped, no reuse (pipx install reuse)"
fi
if cargo about --version >/dev/null 2>&1; then
    # Regenerated into a temporary file and compared: the committed attribution has
    # to match each app's Cargo.lock, and --fail catches a license about.toml does
    # not accept.
    for app in apps/*/Cargo.toml; do
        want="$(dirname "$app")/THIRD-PARTY-LICENSES.md"
        tmp=$(mktemp)
        cargo about generate --fail --manifest-path "$app" \
            -c about.toml about.hbs -o "$tmp" >/dev/null 2>&1
        if cmp -s "$tmp" "$want"; then
            echo "$want: up to date"
            rm -f "$tmp"
        else
            echo "$want is stale: run scripts/gen-third-party-licenses.sh" >&2
            rm -f "$tmp"
            exit 1
        fi
    done
else
    echo "third-party licenses: skipped, no cargo-about"
fi

echo "== all green =="
