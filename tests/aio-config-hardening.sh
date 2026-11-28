#!/bin/bash
# All-in-One image: hardening of the user settings files.
#   I1: unknown keys (PATH, LD_PRELOAD, ...) in /config/overrides.env and
#       /config/import.env are ignored with a warning; planted programs on
#       such a PATH never run (also after a restart).
#   M7: /config/postgres/data is 0700 right after the first start.
#   M2: the base image's POSTGRES_DB does not beat overrides.env.
# Usage: AIO_IMAGE=tivio-aio:local tests/aio-config-hardening.sh
# Needs docker and a built image (aio/build.sh --load). Uses alpine:3.20 to
# remove files owned by the container's users.
set -uo pipefail
REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
IMG=${AIO_IMAGE:-tivio-aio:local}
NAME=tivio-aio-hardening-$$
BASE=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-hardening.XXXXXX")
CFG=$BASE/config
W=$BASE/repo
cleanup() {
    docker rm -f "$NAME" >/dev/null 2>&1
    docker run --rm -v "$BASE:/b" alpine:3.20 rm -rf /b/config >/dev/null 2>&1
    rm -rf "$BASE"
}
trap cleanup EXIT
mkdir -p "$CFG" "$W/scripts"
cp -R "$REPO/scripts/lib" "$W/scripts/"
cp "$REPO/scripts/generate-secrets.sh" "$REPO/.env.example" "$W/"
mv "$W/generate-secrets.sh" "$W/scripts/"
fails=0
ok() { if [ "$2" = "$3" ]; then echo "PASS $1"; else echo "FAIL $1: expected [$2] got [$3]"; fails=1; fi; }
(cd "$W" && cp .env.example .env && sh scripts/generate-secrets.sh >/dev/null)
{ cat "$W/.env"; echo "PATH=/config/evil"; echo "BAR_UNKNOWN=2"; } > "$CFG/import.env"
printf '%s\n' 'PATH=/config/evil' 'LD_PRELOAD=/config/evil/x.so' 'FOO_UNKNOWN=1' 'SMTP_SENDER_NAME=OverrideCheck' > "$CFG/overrides.env"
mkdir -p "$CFG/evil"
for p in psql curl pg_isready wget s6-notifyoncheck s6-setuidgid; do
  printf '#!/bin/sh\ntouch /config/PWNED-%s\nexit 1\n' "$p" > "$CFG/evil/$p"; chmod 755 "$CFG/evil/$p"
done
docker run -d --name "$NAME" -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test "$IMG" >/dev/null
# M7: mode of the data directory right after the first start became ready.
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "first start healthy" "running healthy" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")"
ok "M7 data dir mode on the first start" "700 postgres" "$(docker exec "$NAME" stat -c '%a %U' /config/postgres/data)"
ok "I1 no planted program ran" "" "$(docker exec "$NAME" sh -c 'ls /config | grep PWNED')"
ok "I1 runtime.env has no PATH/LD_PRELOAD/unknown keys" "0" "$(docker exec "$NAME" sh -c "grep -cE '^(PATH|LD_PRELOAD|FOO_UNKNOWN|BAR_UNKNOWN)=' /run/tivio/runtime.env")"
ok "I1 imported.env has no PATH/unknown keys" "0" "$(docker exec "$NAME" sh -c "grep -cE '^(PATH|BAR_UNKNOWN)=' /config/imported.env")"
echo "warnings:"; docker logs "$NAME" 2>&1 | grep "ignoring unknown setting" | sed 's/^/  /'
ok "I1 warnings name the keys only" "0" "$(docker logs "$NAME" 2>&1 | grep -c '/config/evil')"
ok "allowed override still applies (GoTrue)" "GOTRUE_SMTP_SENDER_NAME=OverrideCheck" "$(docker exec -u tivio-auth "$NAME" sh -c 'pid=$(ps -o pid,user | awk "\$2 ~ /^tivio-au/ {print \$1; exit}"); tr "\0" "\n" < /proc/$pid/environ | grep ^GOTRUE_SMTP_SENDER_NAME=')"
ok "PATH of the migrate script's world unchanged (tivio env)" "PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" "$(docker exec -u tivio-tivio "$NAME" sh -c 'pid=$(ps -o pid,user | awk "\$2 ~ /^tivio-ti/ {print \$1; exit}"); tr "\0" "\n" < /proc/$pid/environ | grep ^PATH=')"
docker stop -t 30 "$NAME" >/dev/null; docker start "$NAME" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "restart healthy, still no planted program ran" "running healthy|" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")|$(docker exec "$NAME" sh -c 'ls /config | grep PWNED')"
docker rm -f "$NAME" >/dev/null

# M2: POSTGRES_DB of the base image does not beat overrides.env; an explicit
# container variable still does. (init alone, as root.)
init_db() { docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test "$@" --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null && grep "^POSTGRES_DB=" /run/tivio/runtime.env'; }
printf 'POSTGRES_DB=otherdb\n' > $BASE/ov.env
docker run --rm -v "$CFG:/config" -v $BASE/ov.env:/ov.env:ro alpine:3.20 sh -c 'cp /ov.env /config/overrides.env'
ok "M2 overrides.env POSTGRES_DB beats the base image ENV" "POSTGRES_DB='otherdb'" "$(init_db)"
ok "M2 explicit container variable still wins" "POSTGRES_DB='thirddb'" "$(init_db -e POSTGRES_DB=thirddb)"
docker run --rm -v "$CFG:/config" alpine:3.20 rm -f /config/overrides.env
ok "M2 default without overrides" "POSTGRES_DB='postgres'" "$(init_db)"
[ "$fails" -eq 0 ] && echo "aio-config-hardening: OK" || { echo "aio-config-hardening: FAILED"; exit 1; }
