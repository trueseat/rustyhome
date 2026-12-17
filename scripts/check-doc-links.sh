#!/bin/sh
# Rough markdown link check: every relative [text](target) link in
# README.md and docs/*.md must resolve to an existing file, and a
# #anchor, if present, must match a heading in that file (GitHub
# slug rules, approximated). External URLs are skipped. Exit 1 on
# any broken link. No network, no dependencies beyond POSIX tools.
set -u
cd "$(dirname "$0")/.." || exit 2

fail=0
for md in README.md docs/*.md; do
    # Extract link targets, one per line.
    grep -o ']([^)]*)' "$md" | sed 's/^](//; s/)$//' | while IFS= read -r target; do
        case "$target" in
            http://*|https://*|mailto:*|'') continue ;;
        esac
        path=${target%%#*}
        anchor=''
        case "$target" in *#*) anchor=${target#*#} ;; esac
        if [ -z "$path" ]; then
            file=$md
        else
            file=$(dirname "$md")/$path
        fi
        if [ ! -e "$file" ]; then
            echo "$md: broken link -> $target (no such file: $file)"
            echo broken >> /tmp/.rustyhome-doc-links.$$
            continue
        fi
        if [ -n "$anchor" ] && [ -f "$file" ]; then
            # Slugify headings the way GitHub roughly does.
            if ! grep '^#' "$file" \
                | sed 's/^#* //; s/[^A-Za-z0-9 _-]//g' \
                | tr 'A-Z ' 'a-z-' \
                | grep -qx "$anchor"; then
                echo "$md: broken anchor -> $target (no heading #$anchor in $file)"
                echo broken >> /tmp/.rustyhome-doc-links.$$
            fi
        fi
    done
done

if [ -e /tmp/.rustyhome-doc-links.$$ ]; then
    rm -f /tmp/.rustyhome-doc-links.$$
    fail=1
fi
if [ "$fail" -eq 0 ]; then
    echo "doc links OK"
fi
exit "$fail"
