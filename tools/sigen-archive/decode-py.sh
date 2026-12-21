#!/bin/sh
# Runs the old logger's decode.py over the synced archive, for the golden
# tests. It only reads the old repo, and writes no bytecode there.
#
#   tools/sigen-archive/decode-py.sh days       # each day in ../data/sigen-archive
#   tools/sigen-archive/decode-py.sh fixtures   # the committed fixtures
#
# `days` writes ../data/decode-py/<date>.jsonl.gz with the published
# fields only, skipping days already done. `fixtures` cuts the fixtures
# again from the archive and writes decode-py.jsonl.gz beside each, with
# every register decode.py can read.
#
# SIGEN_OLD_REPO is the old repo (default ../../sigen-modbus-logger, beside
# the parent folder), and SIGEN_ARCHIVE_DIR the archive.
set -eu

cd "$(dirname "$0")/../.."
old=$(cd "${SIGEN_OLD_REPO:-../../sigen-modbus-logger}" && pwd)
archive=$(cd "${SIGEN_ARCHIVE_DIR:-../data/sigen-archive}" && pwd)
decode() { PYTHONDONTWRITEBYTECODE=1 python3 "$old/decode.py" "$@"; }

case "${1:-}" in
days)
    out=$(cd .. && mkdir -p data/decode-py && cd data/decode-py && pwd)
    keys=$(jq -r '[.fields[] | select(.block != "identity") | .key] | join(",")' \
        devices/sigen-core/fields.json)
    for manifest in "$archive"/sigen-*-08c047b8.manifest.json; do
        date=$(basename "$manifest" | cut -c7-14)
        set -- "$archive"/sigen-"$date"T*-08c047b8.bin.gz
        [ -e "$1" ] || continue
        [ -e "$out/$date.jsonl.gz" ] && continue
        echo "decode-py: $date" >&2
        decode "$manifest" "$@" --fields "$keys" --format jsonl | gzip -n > "$out/$date.jsonl.gz.tmp"
        mv "$out/$date.jsonl.gz.tmp" "$out/$date.jsonl.gz"
    done
    ;;
fixtures)
    fixtures=tools/sigen-archive/tests/fixtures
    # name, start (UTC) and minutes: a sunny midday, and the start of the
    # outage of 2026-09-04.
    for cut in "sunny 2026-10-17T23:00:00Z 6" "outage 2026-09-03T14:58:00Z 6"; do
        set -- $cut
        rm -rf "${fixtures:?}/$1"
        cargo run --quiet -p sigen-archive -- fixture "$archive" "$2" "$3" "$fixtures/$1"
        (cd "$fixtures/$1" && decode ./*.manifest.json ./*.bin.gz --all --format jsonl |
            gzip -n -9 > decode-py.jsonl.gz)
    done
    ;;
*)
    sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
    ;;
esac
