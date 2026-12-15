#!/bin/bash
# Push built apps to a Flipper One's ~/Apps, where flipctl finds them without a
# restart.
#
# Usage:
#   tools/appimage/deploy.sh --apps       every bundle in target/appimage and every
#                                         script app under apps/
#   tools/appimage/deploy.sh --app NAME   only NAME: a bundle by its directory under
#                                         apps/, a script by its path there
#                                         ("Network/ping.fap.py"). Repeatable
#
# A bundle is pushed as tools/appimage/build.sh last made it, so build the app first:
# this puts files in a folder and builds nothing.
#
# Environment:
#   FLIPPER_HOST  required: the device's address changes with the booted profile
#   FLIPPER_USER  default user
#   FLIPPER_PASS  default user; unset it to use key auth instead
set -euo pipefail

HERE=$(cd "$(dirname "$0")/../.." && pwd)
HOST="${FLIPPER_HOST-}"
USER_="${FLIPPER_USER:-user}"
PASS="${FLIPPER_PASS-user}"

APPS=no
# The apps --app named; empty pushes them all.
ONLY=()
while [ $# -gt 0 ]; do
    case "$1" in
        --apps)    APPS=yes ;;
        --app)
            [ $# -ge 2 ] || { echo "--app needs a name" >&2; exit 2; }
            APPS=yes; ONLY+=("$2"); shift ;;
        --app=*)   APPS=yes; ONLY+=("${1#--app=}") ;;
        -h|--help) sed -n '2,18p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
if [ "$APPS" = no ]; then
    sed -n '2,18p' "$0" >&2
    exit 2
fi
if [ -z "$HOST" ]; then
    echo "set FLIPPER_HOST to the device address" >&2
    exit 2
fi

# Password auth only if sshpass is present and FLIPPER_PASS is set; otherwise
# plain ssh, which picks up keys.
# One connection, reused. A deploy makes a dozen ssh calls and each was paying a
# full TCP and auth handshake; multiplexing them onto a single master cuts that to
# one. The socket lives in a temp dir and is closed on exit.
MUX_DIR=$(mktemp -d)
trap 'ssh -O exit -o ControlPath="$MUX_DIR/s" "$USER_@$HOST" 2>/dev/null; rm -rf "$MUX_DIR"' EXIT
MUX=(-o ControlMaster=auto -o ControlPath="$MUX_DIR/s" -o ControlPersist=60)

# Host keys are never stored: the device is reflashed often and every flash brings new
# ones, so a remembered key turns the next deploy into "REMOTE HOST IDENTIFICATION HAS
# CHANGED" and a manual ssh-keygen -R before anything works again.
KEYS=(-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR)
if [ -n "${PASS:-}" ] && command -v sshpass >/dev/null; then
    SSH=(sshpass -p "$PASS" ssh "${KEYS[@]}" "${MUX[@]}")
else
    SSH=(ssh "${KEYS[@]}" "${MUX[@]}")
fi
run() { "${SSH[@]}" "$USER_@$HOST" "$@"; }

# Refuse anywhere that is not a Flipper One.
guard='test -e /sys/firmware/devicetree/base/model &&
       tr -d "\0" < /sys/firmware/devicetree/base/model | grep -qi flipper'
if ! run "$guard"; then
    echo "refusing: $HOST does not report itself as a Flipper One" >&2
    exit 1
fi

push_apps() {
    local here found app name
    here=$HERE
    found=no
    local id folder rel
    # What --app named and was found, to refuse a name that matched nothing.
    local pushed=()
    wanted() {
        local n
        [ ${#ONLY[@]} -eq 0 ] && return 0
        for n in "${ONLY[@]}"; do [ "$n" = "$1" ] && return 0; done
        return 1
    }
    for app in "$here"/target/appimage/*.AppImage; do
        [ -e "$app" ] || continue
        name=$(basename "$app")
        id=${name%-aarch64.fap.AppImage}
        wanted "$id" || continue
        found=yes
        pushed+=("$id")
        # An app may say which folder of the Apps list it belongs in, which is how the
        # runtimes stay out of the top level. Read from the source manifest, because
        # the bundle carries only the keys flipctl itself reads.
        folder=$(sed -n 's/^folder *= *"\(.*\)"/\1/p' "$here/apps/$id/app.toml" 2>/dev/null | head -1)
        rel=$name
        [ -n "$folder" ] && rel="$folder/$name"
        echo "== pushing $rel to ~/Apps =="
        run "mkdir -p \"\$HOME/Apps/$folder\" && cat > \"\$HOME/Apps/$rel.new\" && chmod 755 \"\$HOME/Apps/$rel.new\" && mv -f \"\$HOME/Apps/$rel.new\" \"\$HOME/Apps/$rel\"" \
            < "$app"
    done

    # Script apps: every .py under apps/ that is not part of a bundle's source, sent
    # as a tar so a folder here lands as the same folder there. flipctl groups the
    # Apps list by those folders, so the layout is the menu.
    local scripts
    # Found the way flipctl finds them: the block in the head makes a file an app,
    # whatever its extension, so a new language needs nothing here.
    # A bundle's build tree is tens of thousands of files and never holds an app.
    scripts=$(cd "$here/apps" && find . -name target -prune -o -type f -not -path "*/__pycache__/*" -print \
        | while IFS= read -r f; do
            # A bundle's own sources are not script apps, and its manifest can be any
            # number of directories above the file: python-runtime/flipctl/*.py is
            # the runtime's library, not something to drop in the Apps folder.
            d=$(dirname "$f")
            while [ "$d" != "." ] && [ ! -e "$d/app.toml" ]; do d=$(dirname "$d"); done
            # An if, not a test-and-print: the last file found is usually an
            # excluded one, and under set -e a false status there ends the deploy.
            # A folder may carry an icon.png for its own row, which has no block to
            # find it by: named rather than sniffed, so nothing else in a folder is
            # swept along.
            if [ "$d" = "." ] && wanted "${f#./}" && { [ "$(basename "$f")" = icon.png ] \
                    || grep -q "/// flipctl" <<<"$(head -c 8192 "$f")"; }; then
                printf '%s\n' "$f"
            fi
        done)
    if [ -n "$scripts" ]; then
        while IFS= read -r f; do pushed+=("${f#./}"); done <<< "$scripts"
        found=yes
        printf '%s\n' "$scripts" | sed 's|^\./|== pushing |;s|$| to ~/Apps ==|'
        printf '%s\n' "$scripts" | tar czf - -C "$here/apps" -T - \
            | run "mkdir -p ~/Apps && tar xzf - -C ~/Apps"
    fi
    local n p missing=no
    for n in "${ONLY[@]}"; do
        for p in "${pushed[@]}"; do [ "$p" = "$n" ] && continue 2; done
        echo "--app $n: no such bundle in target/appimage or script under apps/" >&2
        missing=yes
    done
    [ "$missing" = no ] || exit 1
    if [ "$found" = no ]; then
        echo "--apps: nothing under target/appimage; run tools/appimage/build.sh first" >&2
    fi
}

push_apps
