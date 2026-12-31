#!/bin/sh
# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only
# Put SIECode in the menu and on PATH, for this user:   ./install.sh
# Take it away again, without your settings and keys:   ./install.sh --remove
# For all users, as root:                               PREFIX=/usr/local ./install.sh
# Without the package, get the newest release first:    curl -fsSL ADDRESS_OF_THIS_FILE | sh
set -eu

# Get the newest release, check that it came whole, and let its own install.sh install it.
from_web() {
    if [ "$(uname -s) $(uname -m)" != "Linux x86_64" ]; then
        echo "There is a package for 64-bit Linux on x86 only." >&2
        exit 1
    fi
    folder=$(mktemp -d)
    trap 'rm -rf -- "$folder"' EXIT
    trap 'exit 1' HUP INT TERM
    curl -fsSL -o "$folder/release" https://api.github.com/repos/wirta/SIEcode/releases/latest
    # GitHub tells the checksum of a file before its address.
    found=$(sed -n \
        -e 's/^ *"digest": "sha256:\([0-9a-f]*\)".*/\1/' -e 't keep' \
        -e 's/^ *"browser_download_url": "\(https:[^"]*-linux-x64\.tar\.gz\)".*/\1/' -e 't show' \
        -e d -e ':keep' -e h -e d -e ':show' -e 'H;x;s/\n/ /p;q' "$folder/release")
    sum=${found%% *}
    address=${found#* }
    if [ ${#sum} -ne 64 ]; then
        echo "The newest release has no Linux package with a checksum." >&2
        exit 1
    fi
    echo "Downloading $address"
    curl -fsSL -o "$folder/package" "$address"
    if ! echo "$sum  $folder/package" | sha256sum -c --status; then
        echo "The download is damaged, so nothing was installed. Try again." >&2
        exit 1
    fi
    mkdir "$folder/unpacked"
    tar xzf "$folder/package" -C "$folder/unpacked" --strip-components=1
    if ! "$folder/unpacked/siecode" --version; then
        echo "SIECode does not start on this system, so nothing was installed." >&2
        exit 1
    fi
    sh "$folder/unpacked/install.sh"
}

from=$(dirname -- "$(readlink -f -- "$0")")
prefix=${PREFIX:-$HOME/.local}
program=$prefix/bin/siecode
entry=$prefix/share/applications/siecode.desktop
icon=$prefix/share/icons/hicolor/scalable/apps/siecode.svg
texts=$prefix/share/doc/siecode

case ${1:-} in
--remove)
    rm -f -- "$program" "$entry" "$icon" "$texts/LICENSE" "$texts/README.md" "$texts/THIRD_PARTY_LICENSES.txt"
    rmdir -- "$texts" 2>/dev/null || true
    echo "SIECode was removed from $prefix."
    exit
    ;;
'') ;;
*)
    echo "Usage: ./install.sh [--remove]" >&2
    exit 2
    ;;
esac

# A script that comes through a pipe has no file of its own.
case $0 in
*install.sh) ;;
*)
    from_web
    exit
    ;;
esac

install -Dm755 -- "$from/siecode" "$program"
install -Dm644 -- "$from/siecode.svg" "$icon"
for text in LICENSE README.md THIRD_PARTY_LICENSES.txt; do
    install -Dm644 -- "$from/$text" "$texts/$text"
done
# The menu does not always look where the user's own programs are.
mkdir -p -- "$(dirname -- "$entry")"
while IFS= read -r line; do
    case $line in
    Exec=*) printf 'Exec="%s" gui\n' "$program" ;;
    *) printf '%s\n' "$line" ;;
    esac
done <"$from/siecode.desktop" >"$entry"
chmod 644 -- "$entry"
echo "SIECode is in the menu now, and here: $program"
case :$PATH: in
*:"$prefix/bin":*) ;;
*) echo "To start it as siecode in a terminal, add $prefix/bin to PATH." ;;
esac
