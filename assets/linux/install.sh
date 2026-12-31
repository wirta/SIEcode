#!/bin/sh
# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only
# Put SIECode in the menu and on PATH, for this user:   ./install.sh
# Take it away again, without your settings and keys:   ./install.sh --remove
# For all users, as root:                               PREFIX=/usr/local ./install.sh
set -eu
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
