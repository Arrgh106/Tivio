#!/bin/bash
# All-in-One image: hardening of the user settings files.
#   I1: unknown keys (PATH, LD_PRELOAD, ...) in /config/overrides.env and
#       /config/import.env are ignored with a warning; planted programs on
#       such a PATH never run (also after a restart).
#   M7: /config/postgres/data is 0700 right after the first start.
#   S1: hostile lines in /config/secrets.env (TIVIO_PATH, PATH, LD_PRELOAD,
#       ENV, TIVIO_RUN) are ignored; the real secrets still load.
#   M2: the base image's POSTGRES_DB does not beat overrides.env.
#   D1/D2: a link in place of a directory of /config (postgres, storage,
#       caddy, cache, backups, exports) or inside backups/ is never followed
#       by root (config-dirs.js).
#   D3/D4: a service's directory renamed into another tree's place stops
#       the start; hard links, root's and services' files in backups/ keep
#       their owner.
#   L1: a symbolic link (or a directory) in place of secrets.env,
#       overrides.env, import.env, import.env.done or imported.env stops
#       init before root chowns, chmods or reads the link target.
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
ok "I1 no planted program ran" "" "$(ls "$CFG" | grep PWNED)"
ok "I1 runtime.env has no PATH/LD_PRELOAD/unknown keys" "0" "$(docker exec "$NAME" sh -c "grep -cE '^(PATH|LD_PRELOAD|FOO_UNKNOWN|BAR_UNKNOWN)=' /run/tivio/runtime.env")"
ok "I1 imported.env has no PATH/unknown keys" "0" "$(docker exec "$NAME" sh -c "grep -cE '^(PATH|BAR_UNKNOWN)=' /config/imported.env")"
echo "warnings:"; docker logs "$NAME" 2>&1 | grep "ignoring unknown setting" | sed 's/^/  /'
ok "I1 warnings name the keys only" "0" "$(docker logs "$NAME" 2>&1 | grep -c '/config/evil')"
ok "allowed override still applies (GoTrue)" "GOTRUE_SMTP_SENDER_NAME=OverrideCheck" "$(docker exec -u tivio-auth "$NAME" sh -c 'pid=$(ps -o pid,user | awk "\$2 ~ /^tivio-au/ {print \$1; exit}"); tr "\0" "\n" < /proc/$pid/environ | grep ^GOTRUE_SMTP_SENDER_NAME=')"
ok "PATH of the migrate script's world unchanged (tivio env)" "PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" "$(docker exec -u tivio-tivio "$NAME" sh -c 'pid=$(ps -o pid,user | awk "\$2 ~ /^tivio-ti/ {print \$1; exit}"); tr "\0" "\n" < /proc/$pid/environ | grep ^PATH=')"
docker stop -t 30 "$NAME" >/dev/null; docker start "$NAME" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "restart healthy, still no planted program ran" "running healthy|" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")|$(ls "$CFG" | grep PWNED)"
docker stop -t 30 "$NAME" >/dev/null

# S1: secrets.env belongs to PUID and is untrusted too. Hostile lines next to
# the real secrets: none of them reaches runtime.env, the planted programs
# never run, and the real secrets still load.
anon=$(grep '^ANON_KEY=' "$W/.env" | cut -d= -f2-)
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'printf "%s\n" "TIVIO_PATH=/config/evil" "PATH=/config/evil" "LD_PRELOAD=/config/evil/x.so" "ENV=/config/evil/env.sh" "TIVIO_RUN=/config/evil" >> /config/secrets.env'
since=$(date -u +%Y-%m-%dT%H:%M:%SZ)
docker start "$NAME" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "S1 start with hostile secrets.env healthy" "running healthy" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")"
ok "S1 no planted program ran" "" "$(ls "$CFG" | grep PWNED)"
ok "S1 runtime.env has none of the hostile keys" "0" "$(docker exec "$NAME" sh -c "grep -cE '^(TIVIO_PATH|PATH|LD_PRELOAD|ENV|TIVIO_RUN)=' /run/tivio/runtime.env")"
ok "S1 legitimate secrets still load (discovery key = ANON_KEY)" "$anon" "$(docker exec "$NAME" wget -q -O - http://127.0.0.1:8000/.well-known/nuvio | sed -n 's/.*"publishable_key":"\([^"]*\)".*/\1/p')"
ok "S1 Tivio healthy with the stored secrets" "200" "$(docker exec "$NAME" curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:80/manage/healthz)"
echo "warnings:"; docker logs --since "$since" "$NAME" 2>&1 | grep "only secrets belong there" | sed 's/^/  /'
ok "S1 warned about the five keys" "5" "$(docker logs --since "$since" "$NAME" 2>&1 | grep -c 'only secrets belong there')"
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

# L1: /config and its single files belong to PUID, so PUID can swap one of
# them for a symbolic link. init (root) must refuse to start and leave the
# link target alone: no chown, no chmod, nothing read from it.
shadow_before=$(docker run --rm --entrypoint stat "$IMG" -c '%U:%G %a' /etc/shadow)
pg_version_before=$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c '%u:%g %a' /config/postgres/data/PG_VERSION)
# link_case FILE TARGET: FILE in /config becomes a link to TARGET (a path in
# the container) for one init run. Prints "rc=N|TARGET owner mode|errors".
link_case() {
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "[ ! -e /config/$1 ] || mv /config/$1 /config/$1.keep; ln -s '$2' /config/$1"
    docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c \
        "/usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=\$?; printf 'rc=%s|%s|%s' \"\$rc\" \"\$(stat -c '%U:%G %a' '$2')\" \"\$(grep -c 'is a symbolic link' /tmp/err)\""
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "rm -f /config/$1; [ ! -e /config/$1.keep ] || mv /config/$1.keep /config/$1"
}
for user_file in secrets.env overrides.env import.env import.env.done imported.env; do
    ok "L1 $user_file -> /etc/shadow refused, target untouched" "rc=1|$shadow_before|1" "$(link_case "$user_file" /etc/shadow)"
done
# A target inside /config that root would otherwise hand to PUID.
docker run --rm -v "$CFG:/config" alpine:3.20 ln -s /config/postgres/data/PG_VERSION /config/overrides.env
ok "L1 overrides.env -> PG_VERSION refused" "1" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>&1; echo $?')"
ok "L1 PG_VERSION keeps its owner and mode" "$pg_version_before" "$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c '%u:%g %a' /config/postgres/data/PG_VERSION)"
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'rm -f /config/overrides.env; mkdir /config/import.env'
ok "L1 import.env as a directory refused" "1|1" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=$?; printf "%s|%s" "$rc" "$(grep -c "is not a regular file" /tmp/err)"')"
docker run --rm -v "$CFG:/config" alpine:3.20 rmdir /config/import.env
ok "L1 init runs again without the links" "POSTGRES_DB='postgres'" "$(init_db)"
ok "L1 secrets.env still PUID's and 0600" "99:100 600" "$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c '%u:%g %a' /config/secrets.env)"


# D1: the directories of /config belong to directories PUID can rename and
# replace with a link. init (root) must refuse to start and leave the link
# target alone: no chown, no chmod, nothing created in it.
# dir_case DIR TARGET: /config/DIR becomes a link to TARGET (a root-owned
# directory of the image) for one init run. Prints "rc=N|TARGET unchanged
# or CHANGED|errors naming it".
dir_case() {
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "mv /config/$1 /config/$1.keep && ln -s '$2' /config/$1"
    docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c \
        "before=\$(stat -c '%U:%G %a' '$2'; ls -A '$2' | wc -l); /usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=\$?; after=\$(stat -c '%U:%G %a' '$2'; ls -A '$2' | wc -l); [ \"\$before\" = \"\$after\" ] && state=unchanged || state=CHANGED; printf 'rc=%s|%s|%s' \"\$rc\" \"\$state\" \"\$(grep -c '/config/$1 is a symbolic link or not a directory' /tmp/err)\""
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "rm -f /config/$1 && mv /config/$1.keep /config/$1"
}
ok "D1 postgres -> /usr/share refused, target untouched" "rc=1|unchanged|1" "$(dir_case postgres /usr/share)"
ok "D1 storage -> /etc refused, target untouched" "rc=1|unchanged|1" "$(dir_case storage /etc)"
ok "D1 caddy -> /usr/lib refused, target untouched" "rc=1|unchanged|1" "$(dir_case caddy /usr/lib)"
ok "D1 cache -> /usr/bin refused, target untouched" "rc=1|unchanged|1" "$(dir_case cache /usr/bin)"
ok "D1 backups -> /usr/sbin refused, target untouched" "rc=1|unchanged|1" "$(dir_case backups /usr/sbin)"
ok "D1 exports -> /var refused, target untouched" "rc=1|unchanged|1" "$(dir_case exports /var)"
# D2: links inside PUID's backups/ are changed themselves, never followed.
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'mkdir -p /config/backups/nested && ln -s /etc /config/backups/evil && ln -s /etc/shadow /config/backups/nested/shadow'
ok "D2 links in backups/: targets untouched, links left alone" "rc=0|root:root 755|$shadow_before|0:0|0:0" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>&1; rc=$?; printf "rc=%s|%s|%s|%s|%s" "$rc" "$(stat -c "%U:%G %a" /etc)" "$(stat -c "%U:%G %a" /etc/shadow)" "$(stat -c "%u:%g" /config/backups/evil)" "$(stat -c "%u:%g" /config/backups/nested/shadow)"')"
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'rm -rf /config/backups/nested /config/backups/evil'
ok "D2 init runs again without the links" "POSTGRES_DB='postgres'" "$(init_db)"

# D3: a directory of another service renamed into a tree's place (rename
# within /config needs no permission on the directory itself): the start
# stops, and nothing of that service changes hands.
# rename_case FROM TO: /config/TO is moved aside, /config/FROM takes its
# place for one init run. Prints "rc=N|owner of the moved tree's files
# before = after|errors".
rename_case() {
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "mv /config/$2 /config/$2.keep && mv /config/$1 /config/$2"
    docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c \
        "before=\$(find /config/$2 -exec stat -c '%u:%g' {} + | sort | uniq -c | tr -s ' \n' ' '); /usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=\$?; after=\$(find /config/$2 -exec stat -c '%u:%g' {} + | sort | uniq -c | tr -s ' \n' ' '); [ \"\$before\" = \"\$after\" ] && state=unchanged || state=\"CHANGED \$before -> \$after\"; printf 'rc=%s|%s|%s' \"\$rc\" \"\$state\" \"\$(grep -c 'belongs to another service' /tmp/err)\""
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "mv /config/$2 /config/$1 && mv /config/$2.keep /config/$2"
}
ok "D3 postgres renamed to backups: refused, database stays postgres's" "rc=1|unchanged|1" "$(rename_case postgres backups)"
ok "D3 caddy renamed to exports: refused, keys stay Caddy's" "rc=1|unchanged|1" "$(rename_case caddy exports)"
ok "D3 caddy renamed to storage: refused" "rc=1|unchanged|1" "$(rename_case caddy storage)"
ok "D3 init runs again after the rename" "POSTGRES_DB='postgres'" "$(init_db)"
# D4: in PUID's backups/, a hard link to a file of another service (same
# file system) keeps its owner; a file of root is left alone too; a file of
# another host user becomes PUID's.
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'ln /config/postgres/data/PG_VERSION /config/backups/pg_version_link && : > /config/backups/root-file && : > /config/backups/other-user && chown 1234:1234 /config/backups/other-user'
ok "D4 hard link, root's and another user's file in backups/" "postgres|0:0|99:100" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>&1; printf "%s|%s|%s" "$(stat -c %U /config/postgres/data/PG_VERSION)" "$(stat -c %u:%g /config/backups/root-file)" "$(stat -c %u:%g /config/backups/other-user)"')"
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'rm -f /config/backups/pg_version_link /config/backups/root-file /config/backups/other-user'
# L2: a hard link in place of a user file (same file system as
# /config/postgres): root must not hand the linked file to PUID.
docker run --rm -v "$CFG:/config" alpine:3.20 ln /config/postgres/data/PG_VERSION /config/overrides.env
ok "L2 overrides.env as a hard link to PG_VERSION refused" "1|1" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=$?; printf "%s|%s" "$rc" "$(grep -c "has other hard links" /tmp/err)"')"
ok "L2 PG_VERSION keeps its owner and mode" "$pg_version_before" "$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c '%u:%g %a' /config/postgres/data/PG_VERSION)"
docker run --rm -v "$CFG:/config" alpine:3.20 rm -f /config/overrides.env
# L3: root works on the file it opened, not on the path: a file reached
# through a linked directory (what a swap after the link check amounts to)
# is refused after the open, and its target keeps owner and mode.
ok "L3 a file opened through a link is refused, target untouched" "rc=1|$shadow_before" "$(docker run --rm -v "$CFG:/config" --entrypoint sh "$IMG" -c \
    '. /usr/local/lib/tivio-aio/common.sh; ln -s /etc /config/linkdir; (tivio_user_file_snapshot /config/linkdir/shadow /tmp/copy 99 100) 2>/dev/null; rc=$?; rm -f /config/linkdir; printf "rc=%s|%s" "$rc" "$(stat -c "%U:%G %a" /etc/shadow)"; [ ! -e /tmp/copy ] || echo " COPIED"')"
# L4: writes go through PUID and a rename: a link at the target is
# replaced, its target (a file of root) stays as it was.
ok "L4 a write replaces a link instead of following it" "99:100 600 regular file|new|root:root 644|old" "$(docker run --rm -v "$CFG:/config" --entrypoint sh "$IMG" -c \
    '. /usr/local/lib/tivio-aio/common.sh; echo old > /etc/victim; chmod 644 /etc/victim; ln -s /etc/victim /config/written.env; echo new | tivio_user_file_write /config/written.env 99 100; printf "%s|%s|%s|%s" "$(stat -c "%u:%g %a %F" /config/written.env)" "$(cat /config/written.env)" "$(stat -c "%U:%G %a" /etc/victim)" "$(cat /etc/victim)"; rm -f /config/written.env')"
# Secrets added by a newer version are written back through PUID.
docker run --rm -v "$CFG:/config" alpine:3.20 sed -i '/^TIVIO_DB_PASSWORD=/d' /config/secrets.env
ok "L4 a missing secret is generated into secrets.env (PUID's, 0600)" "1|99:100 600" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>&1; printf "%s|%s" "$(grep -c "^TIVIO_DB_PASSWORD=." /config/secrets.env)" "$(stat -c "%u:%g %a" /config/secrets.env)"')"

# R1: the start-time Storage repair (seed-avatars) takes the lock of the
# tivio tool without waiting: while a backup or restore holds it, the repair
# is skipped with a log line instead of running alongside.
docker run -d --name "$NAME" -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test "$IMG" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "R1 container healthy" "running healthy" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")"
# The holder keeps running (": " after the command) and the repair does not
# inherit its descriptor, as with the tool (s6 starts seed-avatars).
repair_while_locked=$(docker exec "$NAME" sh -c 'exec 9> /run/tivio/tool.lock; flock -n 9 || exit 9; 9>&- /usr/local/lib/tivio-aio/seed-avatars 2>&1; :')
ok "R1 repair skipped while the tool lock is held" "1|0" "$(printf '%s\n' "$repair_while_locked" | grep -c 'skipping the Storage metadata repair')|$(printf '%s\n' "$repair_while_locked" | grep -c 'Storage metadata checked for')"
repair_unlocked=$(docker exec "$NAME" /usr/local/lib/tivio-aio/seed-avatars 2>&1)
ok "R1 repair runs without the lock" "0|1" "$(printf '%s\n' "$repair_unlocked" | grep -c 'skipping the Storage metadata repair')|$(printf '%s\n' "$repair_unlocked" | grep -c 'Storage metadata checked for')"
# R2: a lock file that cannot be opened (here a directory) does not stop the
# start: the repair is skipped with a warning, seed-avatars still succeeds.
ok "R2 unusable lock file: repair skipped, seed-avatars succeeds" "1|0" "$(docker exec "$NAME" sh -c 'mv /run/tivio/tool.lock /run/tivio/tool.lock.keep; mkdir /run/tivio/tool.lock; out=$(/usr/local/lib/tivio-aio/seed-avatars 2>&1); rc=$?; rmdir /run/tivio/tool.lock; mv /run/tivio/tool.lock.keep /run/tivio/tool.lock; printf "%s|%s" "$(printf "%s\n" "$out" | grep -c "cannot open the tool lock")" "$rc"')"
# R3: the stage of a killed restore is removed by the next restore (and on
# every start, by init).
ok "R3 a stale restore stage is removed" "gone" "$(docker exec "$NAME" sh -c 'mkdir -p /run/tivio/restore.stale && : > /run/tivio/restore.stale/database.dump; tivio restore no-such-backup --yes >/dev/null 2>&1; [ -e /run/tivio/restore.stale ] && echo left || echo gone')"
# L5: init opens a user file in its own sh under a time limit: a FIFO
# swapped in after the type check fails the start instead of hanging it.
ok "L5 a FIFO at the open times out" "timed out" "$(docker exec "$NAME" sh -c '. /usr/local/lib/tivio-aio/common.sh; mkfifo /tmp/fifo.env; start=$(date +%s); timeout 2 sh -c "$TIVIO_USER_FILE_OPEN" sh /tmp/fifo.env "" 99 100 /config; rc=$?; rm -f /tmp/fifo.env; [ "$rc" -gt 1 ] && [ $(( $(date +%s) - start )) -lt 10 ] && echo "timed out" || echo "rc=$rc"')"

docker rm -f "$NAME" >/dev/null
[ "$fails" -eq 0 ] && echo "aio-config-hardening: OK" || { echo "aio-config-hardening: FAILED"; exit 1; }
