#!/bin/sh
# Review focus cases of the All-in-One plan, against the image AIO_IMAGE:
#
#  2. docker stop: Postgres shuts down cleanly (exit code 0, cluster state
#     "shut down"), and the next start runs without recovery.
#  4. Restore of a backup made with other keys (a real second installation):
#     refused with a message before anything changes.
#  5. /config owned by PUID 99 / PGID 100 (the Unraid default): first start,
#     restart, backup and restore work, Postgres starts, the owners are right.
#  6. An extension left behind the image (here pg_trgm created at an old
#     version): tivio doctor fails and names it with the restart hint;
#     tivio backup and restore still exit 0, print their result and warn;
#     the restart updates it and doctor passes again.
#
# Case 3 (first start with import.env from an existing installation: tokens
# and stored credentials stay valid) needs a source installation and is
# tests/smoke-aio-move.sh.
#
#   AIO_IMAGE=tivio:local ./tests/aio-review-focus.sh
# AIO_PORT (default 18580) and AIO_PORT + 1 are used on 127.0.0.1.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

AIO_IMAGE=${AIO_IMAGE:?set AIO_IMAGE to the All-in-One image to test}
AIO_PORT=${AIO_PORT:-18580}
A=tivio-aio-rf-unraid
B=tivio-aio-rf-other
A_URL="http://127.0.0.1:$AIO_PORT"
B_URL="http://127.0.0.1:$((AIO_PORT + 1))"

fail() {
    echo "FAIL $*" >&2
    exit 1
}
pass() {
    echo "PASS $*"
}
command -v jq >/dev/null 2>&1 || fail "jq is required"

CFG=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-rf.XXXXXX")
cleanup() {
    status=$?
    for name in "$A" "$B"; do
        if [ "$status" -ne 0 ]; then
            echo "--- $name log (last lines)" >&2
            docker logs --tail 40 "$name" 2>&1 | grep -v '^{"level":"info"' >&2 || true
        fi
        docker rm -f "$name" >/dev/null 2>&1 || true
    done
    docker run --rm --entrypoint /bin/rm -v "$CFG:/cleanup" "$AIO_IMAGE" -rf /cleanup/a /cleanup/b >/dev/null 2>&1 || true
    rm -rf "$CFG"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$CFG/a/config" "$CFG/b/config"

wait_healthy() {
    tries=0
    while :; do
        state=$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$1")
        case "$state" in
            "running healthy") return 0 ;;
            exited*) fail "$1 exited ($state)" ;;
        esac
        tries=$((tries + 1))
        [ "$tries" -lt 200 ] || fail "$1 not healthy after 10 minutes ($state)"
        sleep 3
    done
}

# sql NAME QUERY: one query as supabase_admin on the socket of container NAME.
sql() {
    PGPASSWORD=$(setting "$1" POSTGRES_PASSWORD) docker exec -e PGPASSWORD "$1" \
        psql -h /var/run/postgresql -U supabase_admin -d postgres -v ON_ERROR_STOP=1 -Atqc "$2"
}

# setting NAME KEY: a resolved setting of container NAME.
setting() {
    "$ROOT/tests/lib/aio-env" "$1" | grep "^$2=" | tail -n 1 | cut -d= -f2-
}

# owner NAME PATH: uid:gid mode inside container NAME.
owner() {
    docker exec "$1" stat -c '%u:%g %a' "$2"
}

# users NAME URL: number of accounts (GoTrue admin API, service key).
users() {
    users_key=$(setting "$1" SERVICE_ROLE_KEY)
    curl -fsS -H "apikey: $users_key" -H "Authorization: Bearer $users_key" \
        "$2/auth/v1/admin/users?per_page=1000" | jq '.users | length'
}

# signup URL ANON_KEY EMAIL PASSWORD
signup() {
    status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
        -H "apikey: $2" -H "Authorization: Bearer $2" -H "Content-Type: application/json" \
        --data "{\"email\":\"$3\",\"password\":\"$4\"}" "$1/auth/v1/signup")
    case "$status" in
        200|201) ;;
        *) fail "signup at $1: HTTP $status" ;;
    esac
}

# signs_in URL ANON_KEY EMAIL PASSWORD
signs_in() {
    curl -sS -X POST -H "apikey: $2" -H "Content-Type: application/json" \
        --data "{\"email\":\"$3\",\"password\":\"$4\"}" "$1/auth/v1/token?grant_type=password" |
        jq -e '.access_token | length > 20' >/dev/null
}

# clean_stop NAME DIR [default]: docker stop, then exit code 0 and a cleanly
# shut down cluster in DIR (the host directory mounted as /config). With
# "default": a plain docker stop, i.e. the container's stop timeout (Docker's
# default of 10 s, set explicitly on container A because Docker Desktop
# gives containers 1 s); otherwise docker stop -t 60.
clean_stop() {
    stop_start=$(date +%s)
    if [ "${3-}" = default ]; then
        docker stop "$1" >/dev/null
    else
        docker stop -t 60 "$1" >/dev/null
    fi
    stop_seconds=$(($(date +%s) - stop_start))
    exit_code=$(docker inspect -f '{{.State.ExitCode}}' "$1")
    [ "$exit_code" = 0 ] || fail "$1: exit code $exit_code after docker stop"
    cluster_state=$(docker run --rm --user 100:101 --entrypoint /nix/var/nix/profiles/default/bin/pg_controldata \
        -v "$2:/config" "$AIO_IMAGE" /config/postgres/data | sed -n 's/^Database cluster state: *//p')
    [ "$cluster_state" = "shut down" ] || fail "$1: Postgres after docker stop: $cluster_state"
}

# --- 5. PUID 99 / PGID 100 ----------------------------------------------------

# An Unraid appdata directory: owned by nobody:users before the first start.
docker run --rm --entrypoint chown -v "$CFG/a:/a" "$AIO_IMAGE" 99:100 /a/config
docker run -d --name "$A" --stop-timeout 10 \
    -p "127.0.0.1:$AIO_PORT:80" \
    -v "$CFG/a/config:/config" \
    -e PUID=99 -e PGID=100 \
    -e TIVIO_PUBLIC_URL="$A_URL" \
    -e TIVIO_PROXY_HOPS=1 \
    -e DISABLE_SIGNUP=false \
    "$AIO_IMAGE" >/dev/null
wait_healthy "$A"
[ "$(owner "$A" /config)" = "99:100 755" ] || fail "owner of /config: $(owner "$A" /config)"
[ "$(owner "$A" /config/secrets.env)" = "99:100 600" ] || fail "owner of secrets.env: $(owner "$A" /config/secrets.env)"
[ "$(owner "$A" /config/backups)" = "99:100 700" ] || fail "owner of backups: $(owner "$A" /config/backups)"
postgres_ids=$(docker exec "$A" sh -c 'echo "$(id -u postgres):$(id -g postgres)"')
[ "$(owner "$A" /config/postgres/data)" = "$postgres_ids 700" ] || fail "owner of the data directory: $(owner "$A" /config/postgres/data)"
docker exec "$A" pg_isready -q -h localhost -p 5432 && docker exec "$A" tivio doctor >/dev/null || fail "Postgres is not ready"
pass "5: first start with PUID 99 / PGID 100, Postgres up, owners and modes as documented"

a_anon=$(setting "$A" ANON_KEY)
email="aio-rf-$(date -u +%s)@example.invalid"
password="Focus-$(openssl rand -hex 12)"
signup "$A_URL" "$a_anon" "$email" "$password"

backup_output=$(docker exec "$A" tivio backup) || fail "tivio backup with PUID 99: $backup_output"
backup_path=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
backup_name=$(basename "$backup_path")
[ "$backup_path" = "/config/backups/$backup_name" ] || fail "unexpected backup path: $backup_path"
for file in "" /manifest.env /database.dump /storage.tar.gz /SHA256SUMS; do
    expected_mode=600
    [ -n "$file" ] || expected_mode=700
    [ "$(owner "$A" "$backup_path$file")" = "99:100 $expected_mode" ] ||
        fail "owner of $backup_path$file: $(owner "$A" "$backup_path$file")"
done
pass "5: tivio backup with PUID 99 ($backup_name, files 99:100)"

# --- 6. An extension behind the image ---------------------------------------

image_trgm=$(sql "$A" "select default_version from pg_available_extensions where name = 'pg_trgm'")
[ -n "$image_trgm" ] && [ "$image_trgm" != 1.3 ] || fail "6: unexpected pg_trgm default version: $image_trgm"
sql "$A" "create extension pg_trgm version '1.3' schema extensions" >/dev/null || fail "6: cannot create pg_trgm 1.3"
# A function of the 1.4 update script already there: the update on the
# starts that backup and restore make fails, pg_trgm stays at 1.3.
sql "$A" "create function extensions.strict_word_similarity(text, text) returns float4 language sql as 'select 0::float4'" >/dev/null ||
    fail "6: cannot create the blocking function"
if output=$(docker exec "$A" tivio doctor 2>&1); then
    fail "6: tivio doctor passes with pg_trgm 1.3"
fi
printf '%s\n' "$output" | grep -Fq "database extensions not at the version of this image: pg_trgm 1.3 (image $image_trgm)" ||
    fail "6: doctor does not name the extension: $output"
printf '%s\n' "$output" | grep -Fq "restart the container (docker restart tivio)" || fail "6: doctor gives no restart hint: $output"
pass "6: tivio doctor fails on pg_trgm 1.3 (image $image_trgm) and names the restart"
# Backup and restore do their work and succeed; the extension is a WARN.
output=$(docker exec "$A" tivio backup 2>&1) || fail "6: tivio backup fails with pg_trgm 1.3: $output"
ext_backup=$(printf '%s\n' "$output" | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
[ -n "$ext_backup" ] || fail "6: tivio backup prints no backup path: $output"
printf '%s\n' "$output" | grep -Fq "WARN database extensions not at the version of this image: pg_trgm 1.3" ||
    fail "6: tivio backup does not warn about pg_trgm: $output"
output=$(docker exec "$A" tivio restore "$ext_backup" --yes 2>&1) || fail "6: tivio restore fails with pg_trgm 1.3: $output"
printf '%s\n' "$output" | grep -q '^Restore complete\. Safety backup: ' || fail "6: tivio restore prints no result: $output"
printf '%s\n' "$output" | grep -Fq "WARN database extensions not at the version of this image: pg_trgm 1.3" ||
    fail "6: tivio restore does not warn about pg_trgm: $output"
[ "$(sql "$A" "select extversion from pg_extension where extname = 'pg_trgm'")" = 1.3 ] || fail "6: pg_trgm is not at 1.3 any more"
sql "$A" "drop function extensions.strict_word_similarity(text, text)" >/dev/null || fail "6: cannot drop the blocking function"
pass "6: tivio backup and restore exit 0, print their result and warn about pg_trgm 1.3"

# --- 2. docker stop and the next start ----------------------------------------

clean_stop "$A" "$CFG/a/config" default
pass "2: plain docker stop (stop timeout 10 s) took ${stop_seconds} s: exit code 0, Postgres cluster state \"shut down\""
since=$(date -u +%Y-%m-%dT%H:%M:%SZ)
docker start "$A" >/dev/null
wait_healthy "$A"
# A cluster in state "shut down" starts without recovery; Postgres runs with
# log_min_messages=fatal, so also look for anything about it in the log.
if docker logs --since "$since" "$A" 2>&1 | grep -Ei 'recovery|not properly shut down|redo (starts|done)'; then
    fail "2: the start after docker stop logged recovery"
fi
docker exec "$A" pg_isready -q -h localhost -p 5432 && docker exec "$A" tivio doctor >/dev/null || fail "Postgres is not ready after the restart"
signs_in "$A_URL" "$a_anon" "$email" "$password" || fail "2: the account does not sign in after the restart"
pass "2: next start healthy, no recovery, data intact"
[ "$(sql "$A" "select extversion from pg_extension where extname = 'pg_trgm'")" = "$image_trgm" ] ||
    fail "6: the start did not update pg_trgm"
docker exec "$A" tivio doctor | grep -qx 'OK  Database extensions (at the versions of this image)' ||
    fail "6: doctor reports no current extensions after the restart"
sql "$A" "drop extension pg_trgm" >/dev/null || fail "6: cannot drop pg_trgm"
pass "6: the restart updated pg_trgm to $image_trgm, doctor passes"
pass "5: restart with PUID 99 / PGID 100"

docker exec "$A" tivio restore "$backup_name" --yes > /dev/null || fail "5: tivio restore with PUID 99"
signs_in "$A_URL" "$a_anon" "$email" "$password" || fail "5: the account does not sign in after the restore"
pass "5: tivio restore of that backup with PUID 99"

# --- 4. Restore of a backup with other keys -----------------------------------

docker run -d --name "$B" \
    -p "127.0.0.1:$((AIO_PORT + 1)):80" \
    -v "$CFG/b/config:/config" \
    -e PUID="$(id -u)" -e PGID="$(id -g)" \
    -e TIVIO_PUBLIC_URL="$B_URL" \
    -e TIVIO_PROXY_HOPS=1 \
    -e DISABLE_SIGNUP=false \
    "$AIO_IMAGE" >/dev/null
wait_healthy "$B"
b_anon=$(setting "$B" ANON_KEY)
[ "$b_anon" != "$a_anon" ] || fail "the second installation has the same keys"
b_email="aio-rf-other-$(date -u +%s)@example.invalid"
signup "$B_URL" "$b_anon" "$b_email" "$password"

# The backup of installation A, as its owner would copy it over.
docker run --rm --entrypoint sh -v "$CFG:/c" "$AIO_IMAGE" -c \
    "cp -R /c/a/config/backups/$backup_name /c/b/config/backups/ && chown -R $(id -u):$(id -g) /c/b/config/backups/$backup_name"
before=$(ls "$CFG/b/config/backups" | sort | tr '\n' ' ')
if output=$(docker exec "$B" tivio restore "$backup_name" --yes 2>&1); then
    fail "4: restore of a backup with other keys succeeded"
fi
printf '%s' "$output" | grep -Fq "backup was made with other secrets" || fail "4: unexpected output: $output"
[ "$(ls "$CFG/b/config/backups" | sort | tr '\n' ' ')" = "$before" ] || fail "4: a backup was written"
[ "$(users "$B" "$B_URL")" = "1" ] || fail "4: the accounts changed"
signs_in "$B_URL" "$b_anon" "$b_email" "$password" || fail "4: the own account is gone"
signs_in "$B_URL" "$b_anon" "$email" "$password" && fail "4: the account of the other installation arrived"
docker exec "$B" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "4: services were stopped"
pass "4: restore with other keys stops with \"$(printf '%s' "$output" | grep -F 'other secrets' | head -n 1)\" before any change"

clean_stop "$A" "$CFG/a/config"
clean_stop "$B" "$CFG/b/config"
pass "2: both containers stop cleanly after backup and restore"
echo "OK  All-in-One review focus cases 2, 4, 5 and 6"
