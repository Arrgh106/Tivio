#!/usr/bin/env bash
# Builds the short clips the add-on plays for requests to Radarr/Sonarr
# (assets/clips/{de,en}/*.mp4, 4 s, 1280x720, no sound): a heading and one
# line below it, in Inter (tools/inter/inter.zip). The clips are committed;
# run this again only after changing a text.
#   bash scripts/make-request-clips.sh
# FFMPEG overrides the ffmpeg binary (default: ffmpeg on PATH).
set -eu

HERE=$(cd "$(dirname "$0")/.." && pwd)
FFMPEG=${FFMPEG:-ffmpeg}
OUT="$HERE/assets/clips"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

unzip -q -o "$HERE/tools/inter/inter.zip" 'InterVariable.ttf' -d "$WORK"
mkdir -p "$OUT/de" "$OUT/en"

# clip <lang> <name> <heading> <line>
clip() {
    # Texts go through files: no escaping of quotes, colons or commas in the
    # filter. ffmpeg runs inside $WORK, so the filter only names relative
    # paths (a Windows drive letter would need escaping there).
    printf '%s' "$3" >"$WORK/heading.txt"
    printf '%s' "$4" >"$WORK/line.txt"
    local font="fontfile=InterVariable.ttf"
    local heading="drawtext=$font:textfile=heading.txt:fontsize=72:fontcolor=white:x=(w-text_w)/2:y=(h/2)-text_h-24"
    local line="drawtext=$font:textfile=line.txt:fontsize=40:fontcolor=0xb4b4c0:x=(w-text_w)/2:y=(h/2)+24"
    (cd "$WORK" && "$FFMPEG" -hide_banner -loglevel error -y \
        -f lavfi -i "color=c=0x0b0b0f:s=1280x720:d=4:r=25" \
        -vf "$heading,$line" \
        -c:v libx264 -profile:v main -level 3.1 -tune stillimage -crf 30 \
        -pix_fmt yuv420p -movflags +faststart -an \
        -map_metadata -1 -fflags +bitexact -flags:v +bitexact \
        out.mp4)
    mv "$WORK/out.mp4" "$OUT/$1/$2.mp4"
}

clip de requested "✓ Angefragt" "Erscheint hier, sobald der Titel geladen ist."
clip de choose "Noch nicht angefragt" "Zum Anfragen bitte „… anfragen“ auswählen."
clip de downloading "Wird schon geladen" "Erscheint hier, sobald der Titel da ist."
clip de available "Schon vorhanden" "Erscheint in Kürze."
clip de error "Anfrage fehlgeschlagen" "Bitte später erneut versuchen."
clip de rate-limited "Zu viele Anfragen" "Bitte später erneut versuchen."
clip de running "Anfrage läuft …" "Der Stand steht gleich in der Liste."
clip de status "Noch nicht da" "Der Stand steht in der Liste."

clip en requested "✓ Requested" "It will show up here once it has been downloaded."
clip en choose "Not requested yet" "To request it, choose “Request …”."
clip en downloading "Already downloading" "It will show up here once it is ready."
clip en available "Already there" "It will show up shortly."
clip en error "Request failed" "Please try again later."
clip en rate-limited "Too many requests" "Please try again later."
clip en running "Request in progress …" "Check the list for its status in a moment."
clip en status "Not there yet" "The list shows its status."
