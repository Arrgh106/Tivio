#!/usr/bin/env bash
# Measures the real MediathekView film list: kept entries, heap use of the
# index, parse time. Usage: mediathek-measure.sh [Filmliste-akt.xz]
# Without an argument the list is downloaded to a temporary file first.
set -euo pipefail

URL=${TIVIO_MEDIATHEK_LIST_URL:-https://liste.mediathekview.de/Filmliste-akt.xz}
cd "$(dirname "${BASH_SOURCE[0]}")/.."

FILE=${1:-}
if [ -z "$FILE" ]; then
  TMP=$(mktemp -d)
  trap 'rm -rf "$TMP"' EXIT
  FILE=$TMP/Filmliste-akt.xz
  curl -fL --output "$FILE" "$URL"
fi

MEDIATHEK_LIST_FILE=$FILE cargo test --release --locked --test mediathek_measure \
  -- --ignored --nocapture measure_real_list
