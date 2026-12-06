#!/bin/sh
# Smoke test: move an All-in-One installation to a new container and back,
# the way docs and spec describe it (backup -> new container with the old
# secrets as /config/import.env -> tivio restore). Formerly the move from
# Compose (smoke-aio-migrate.sh): the source is now an All-in-One container
# of the same image; the checks on the new container are unchanged.
#
#  1. On the source container: the Root account (set up over HTTP with the
#     code of tivio setup-code, the same as in the log), a fixture account
#     (signed in, with a refresh token), a Tivio web session, a Storage file
#     and an object uploaded through the Storage API, then tivio backup.
#  2. A new AIO container takes over the source's secrets.env as import.env;
#     restores that must stop do so before any change (other key
#     fingerprint, other migration count, no fingerprint, no --yes).
#  3. tivio restore: the account signs in on the new container with its
#     password, the source's access token and refresh token still work
#     (devices stay signed in), Root signs in with the source's username and
#     password (the Root account travels with the backup, its sessions do
#     not), its add-ons and the Storage file are there,
#     and the object's GET through the public Storage API answers 200 with
#     its Content-Type.
#  4. docker stop leaves Postgres cleanly shut down.
#  5. Back: tivio backup in the new container, tivio restore of it into the
#     source (the object's GET again).
#
# Only one of the two containers runs at a time.
#   AIO_IMAGE=tivio:local ./tests/smoke-aio-move.sh
# AIO_PORT (default 18480) and AIO_PORT + 1 are the host ports (127.0.0.1)
# of the new and of the source container.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"
. "$ROOT/tests/lib/storage-object.sh"
. "$ROOT/tests/lib/root-setup.sh"

AIO_IMAGE=${AIO_IMAGE:?set AIO_IMAGE to the All-in-One image to test}
AIO_PORT=${AIO_PORT:-18480}
AIO_NAME=tivio-aio-move-smoke
AIO_URL="http://127.0.0.1:$AIO_PORT"
SRC_NAME=tivio-aio-move-source
SRC_PORT=$((AIO_PORT + 1))
SRC_URL="http://127.0.0.1:$SRC_PORT"

fail() {
    echo "FAIL $*" >&2
    exit 1
}
pass() {
    echo "PASS $*"
}

command -v jq >/dev/null 2>&1 || fail "jq is required"

stamp=$(date -u +%s)
email="aio-migrate-$stamp@example.invalid"
password="Migrate-$(openssl rand -hex 12)"
root_name=root
root_password="Root-$(openssl rand -hex 16)"
sentinel="aio-migrate-$stamp.txt"

CFG=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-move.XXXXXX")
SRC=$CFG/source
# /config gets owners of the container users (Postgres data); remove it from
# inside a container.
cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        for name in "$SRC_NAME" "$AIO_NAME"; do
            echo "--- $name log (last lines)" >&2
            docker logs --tail 60 "$name" 2>&1 | grep -v '^{"level":"info"' >&2 || true
        done
    fi
    docker rm -f "$AIO_NAME" "$SRC_NAME" >/dev/null 2>&1 || true
    docker run --rm --entrypoint /bin/rm -v "$CFG:/cleanup" "$AIO_IMAGE" -rf /cleanup/config /cleanup/source >/dev/null 2>&1 || true
    rm -rf "$CFG"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$CFG/config/backups" "$SRC/config"

# wait_healthy NAME: the container NAME is running and healthy.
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

# The source installation: a new container with public sign-up on (the
# fixture account signs up there).
docker run -d --name "$SRC_NAME" \
    -p "127.0.0.1:$SRC_PORT:80" \
    -v "$SRC/config:/config" \
    -e PUID="$(id -u)" -e PGID="$(id -g)" \
    -e TIVIO_PUBLIC_URL="$SRC_URL" \
    -e TIVIO_PROXY_HOPS=1 \
    -e DISABLE_SIGNUP=false \
    "$AIO_IMAGE" >/dev/null
wait_healthy "$SRC_NAME"
"$ROOT/tests/lib/aio-env" "$SRC_NAME" > "$CFG/source.env"

# The settings and keys of the source (its secrets are the new container's).
env_value() {
    grep "^$1=" "$CFG/source.env" | tail -n 1 | cut -d= -f2-
}

source_query() {
    docker exec -e PGPASSWORD="$(env_value POSTGRES_PASSWORD)" "$SRC_NAME" \
        psql -h /var/run/postgresql -U supabase_admin -d "$(env_value POSTGRES_DB)" -Atc "$1"
}

public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
[ "$public_url" = "$SRC_URL" ] || fail "unexpected public URL of the source: $public_url"

# auth_json URL BODY: POST to GoTrue with the publishable key.
auth_post() {
    curl -sS -X POST \
        -H "apikey: $anon_key" \
        -H "Content-Type: application/json" \
        --data "$2" \
        "$1"
}

# --- 1. Source: fixture and backup --------------------------------------------

status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
    -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/signup")
case "$status" in
    200|201) ;;
    *) fail "signup on the source: HTTP $status (is DISABLE_SIGNUP=false?)" ;;
esac
session=$(auth_post "$public_url/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
access_token=$(printf '%s' "$session" | jq -er .access_token) || fail "password sign-in on the source"
refresh_token=$(printf '%s' "$session" | jq -er .refresh_token) || fail "refresh token on the source"
user_id=$(source_query "select id from auth.users where email = '$email'")
[ -n "$user_id" ] || fail "fixture user was not created"
# Two add-ons of the fixture (a new account gets none since migration 37).
source_query "insert into public.addons (user_id, profile_id, url, name, enabled, sort_order) values ('$user_id', 1, 'https://addon-a.example.invalid/manifest.json', 'Fixture A', true, 0), ('$user_id', 1, 'https://addon-b.example.invalid/manifest.json', 'Fixture B', true, 1)" >/dev/null

# A new installation is in setup mode until Root exists: every page of the
# web UI leads to the setup page.
source_tivio=$public_url
root_cookie=$(tivio_root_setup "$source_tivio" "$SRC_NAME" "$root_name" "$root_password") ||
    fail "Root setup on the source"
tivio_signed_in "$source_tivio" "$root_cookie" || fail "the Root session does not work on the source"
pass "Root set up on the source (code of tivio setup-code = code in the log)"

# A Tivio web session. Its cookie is sealed with TIVIO_SECRET_KEY (AES-GCM,
# the same seal as the stored source credentials), so the new container
# accepting it shows that what Tivio encrypted on the source decrypts there.
tivio_cookie=$(tivio_sign_in "$source_tivio" "$email" "$password") ||
    fail "Tivio sign-in on the source"
tivio_signed_in "$source_tivio" "$tivio_cookie" || fail "the Tivio session does not work on the source"

docker exec -u tivio-storage "$SRC_NAME" \
    sh -c "printf 'migrate fixture' > /var/lib/storage/$sentinel"

# An object through the Storage API (not a catalog avatar: those are
# uploaded again after a restore). Its GET needs the extended attributes of
# its file (Content-Type, Cache-Control), which busybox tar drops.
service_key=$(env_value SERVICE_ROLE_KEY)
object_path="avatars/aio-migrate-$stamp.png"
object_file=$(ls assets/avatars/*.png | head -n 1)
object_cache="public, max-age=4243"
storage_upload "$public_url" "$service_key" "$object_path" "$object_file" image/png "$object_cache" ||
    fail "object upload on the source"
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "source before the backup" ||
    fail "object GET on the source"

backup_output=$(docker exec "$SRC_NAME" tivio backup)
backup_name=$(printf '%s\n' "$backup_output" | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
source_backup=$SRC/config/backups/$backup_name
[ -n "$backup_name" ] && [ -d "$source_backup" ] || fail "source backup was not written"
grep -q '^KEY_FINGERPRINT=v1:' "$source_backup/manifest.env" || fail "source backup has no key fingerprint"
grep -qx 'CREATED_BY=aio' "$source_backup/manifest.env" || fail "source backup is not marked CREATED_BY=aio"
pass "source backup with key fingerprint ($backup_name)"
# One container at a time.
docker stop -t 60 "$SRC_NAME" >/dev/null

# --- 2. New container: first start with the source's secrets ------------------

cp "$SRC/config/secrets.env" "$CFG/config/import.env"
cp -R "$source_backup" "$CFG/config/backups/"
docker run -d --name "$AIO_NAME" \
    -p "127.0.0.1:$AIO_PORT:80" \
    -v "$CFG/config:/config" \
    -e PUID="$(id -u)" -e PGID="$(id -g)" \
    -e TIVIO_PUBLIC_URL="$AIO_URL" \
    -e TIVIO_PROXY_HOPS=1 \
    "$AIO_IMAGE" >/dev/null

wait_healthy "$AIO_NAME"
pass "AIO started with the imported secrets"

aio() {
    docker exec "$AIO_NAME" tivio "$@"
}

aio_users() {
    curl -fsS -H "apikey: $(env_value SERVICE_ROLE_KEY)" -H "Authorization: Bearer $(env_value SERVICE_ROLE_KEY)" \
        "$AIO_URL/auth/v1/admin/users?per_page=1000" | jq '.users | length'
}

backup_dirs() {
    ls "$CFG/config/backups" | sort | tr '\n' ' '
}

[ "$(aio_users)" = "0" ] || fail "the new AIO installation already has users"

# variant NAME SED: a copy of the source backup with an edited manifest and
# new checksums.
variant() {
    rm -rf "$CFG/config/backups/$1"
    cp -R "$CFG/config/backups/$backup_name" "$CFG/config/backups/$1"
    sed -i "$2" "$CFG/config/backups/$1/manifest.env"
    (cd "$CFG/config/backups/$1" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
}
variant other-keys "s/^KEY_FINGERPRINT=.*/KEY_FINGERPRINT=v1:$(openssl rand -hex 16):$(openssl rand -hex 32)/"
variant other-version 's/^MIGRATION_COUNT=.*/MIGRATION_COUNT=999/'
variant no-fingerprint '/^KEY_FINGERPRINT/d'

# refused NAME PATTERN ARG...: tivio restore fails with PATTERN, and nothing
# changed: no user, no safety backup, every service still up.
refused() {
    refused_name=$1
    refused_pattern=$2
    shift 2
    before=$(backup_dirs)
    if output=$(aio restore "$@" 2>&1); then
        fail "$refused_name: restore succeeded"
    fi
    printf '%s' "$output" | grep -Fq -- "$refused_pattern" || fail "$refused_name: unexpected output: $output"
    [ "$(backup_dirs)" = "$before" ] || fail "$refused_name: a backup was written"
    [ "$(aio_users)" = "0" ] || fail "$refused_name: the data changed"
    docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "$refused_name: services were stopped"
    pass "$refused_name stops before any change"
}
refused "restore without --yes" "restore is destructive" "$backup_name"
refused "restore with other secrets" "backup was made with other secrets" other-keys --yes
refused "restore of another version" "backup has 999 migrations" other-version --yes
refused "restore without fingerprint" "backup has no key fingerprint" no-fingerprint --yes
# A Storage archive with a link in it (to a secret of /config).
variant link-archive 's/^$//'
mkdir -p "$CFG/link-tree/d"
echo "file" > "$CFG/link-tree/d/f"
ln -s /config/secrets.env "$CFG/link-tree/secrets"
tar -czf "$CFG/config/backups/link-archive/storage.tar.gz" -C "$CFG/link-tree" .
(cd "$CFG/config/backups/link-archive" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
refused "restore of a Storage archive with a link" "holds something other than plain files and directories" link-archive --yes
rm "$CFG/link-tree/secrets"
ln "$CFG/link-tree/d/f" "$CFG/link-tree/d/hard"
tar -czf "$CFG/config/backups/link-archive/storage.tar.gz" -C "$CFG/link-tree" .
(cd "$CFG/config/backups/link-archive" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
refused "restore of a Storage archive with a hard link" "holds something other than plain files and directories" link-archive --yes
rm -rf "$CFG/config/backups/link-archive" "$CFG/link-tree"
rm -rf "$CFG/config/backups/other-keys" "$CFG/config/backups/other-version" "$CFG/config/backups/no-fingerprint"

# --- 3. AIO: restore of the source backup -------------------------------------

aio restore "$backup_name" --yes
pass "tivio restore of the source backup"

session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
printf '%s' "$session" | jq -e '.access_token | length > 20' >/dev/null || fail "password sign-in on the AIO: $session"
pass "fixture account signs in on the AIO with its password"

user=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/auth/v1/user") ||
    fail "the source access token is not accepted by the AIO"
[ "$(printf '%s' "$user" | jq -r .id)" = "$user_id" ] || fail "the source access token names another user"
pass "source access token still valid (same JWT_SECRET)"

refreshed=$(auth_post "$AIO_URL/auth/v1/token?grant_type=refresh_token" "{\"refresh_token\":\"$refresh_token\"}")
printf '%s' "$refreshed" | jq -e '.access_token | length > 20' >/dev/null || fail "the source refresh token does not work on the AIO: $refreshed"
pass "source session continues on the AIO (refresh token)"

tivio_signed_in "$AIO_URL" "tivio_session=not-a-session" && fail "the AIO accepts any Tivio session cookie"
tivio_signed_in "$AIO_URL" "$tivio_cookie" || fail "the source Tivio session (sealed with TIVIO_SECRET_KEY) is not accepted by the AIO"
pass "source Tivio session decrypts on the AIO (same TIVIO_SECRET_KEY)"

tivio_signed_in "$AIO_URL" "$root_cookie" && fail "the source's Root session works on the AIO (sessions are not in the backup)"
aio_root_cookie=$(tivio_sign_in "$AIO_URL" "$root_name" "$root_password") || fail "Root sign-in on the AIO"
tivio_signed_in "$AIO_URL" "$aio_root_cookie" || fail "the Root session does not work on the AIO"
docker exec "$AIO_NAME" tivio setup-code | grep -q 'already set up' || fail "tivio setup-code on the AIO does not say Root is set up"
pass "Root restored with the backup: signs in with the source's username and password, its sessions are not restored"

addons=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/rest/v1/addons?select=id" | jq length)
[ "$addons" = "2" ] || fail "fixture add-ons on the AIO: $addons"
pass "fixture data restored (2 add-ons)"

[ "$(docker exec "$AIO_NAME" cat "/config/storage/$sentinel")" = "migrate fixture" ] || fail "Storage file was not restored"
pass "Storage file restored"

storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "AIO after the restore" ||
    fail "object GET on the AIO after the restore"
pass "restored object served by the AIO Storage API (200, image/png, its Cache-Control)"

safety=$(ls "$CFG/config/backups" | grep -vx "$backup_name" | head -n 1)
[ -n "$safety" ] && grep -qx 'CREATED_BY=aio' "$CFG/config/backups/$safety/manifest.env" || fail "no AIO safety backup"
pass "safety backup written by the AIO ($safety)"

aio doctor > /dev/null || fail "tivio doctor after the restore"
pass "tivio doctor after the restore"

# A restore that fails while replacing the data (a dump cut in half that
# still matches its checksums): the database stays as it was, the services
# stay stopped, and the recovery command the tool prints works from there.
aio_sql() {
    docker exec -e PGPASSWORD="$(env_value POSTGRES_PASSWORD)" "$AIO_NAME" \
        psql -h /var/run/postgresql -U supabase_admin -d "$(env_value POSTGRES_DB)" -Atc "$1"
}
variant broken-dump 's/^$//'
dump="$CFG/config/backups/broken-dump/database.dump"
dump_size=$(wc -c < "$dump")
head -c $((dump_size / 2)) "$dump" > "$dump.half"
mv "$dump.half" "$dump"
(cd "$CFG/config/backups/broken-dump" && sha256sum database.dump storage.tar.gz storage-xattrs.jsonl manifest.env > SHA256SUMS)
if failed_output=$(aio restore broken-dump --yes 2>&1); then
    fail "restore of a damaged dump succeeded"
fi
printf '%s' "$failed_output" | grep -q "could not restore the database (it was left unchanged)" ||
    fail "damaged dump: unexpected output: $failed_output"
recovery=$(printf '%s\n' "$failed_output" | sed -n 's/.*Restore the safety backup with: //p' | tail -n 1)
[ -n "$recovery" ] || fail "damaged dump: no recovery command in: $failed_output"
[ "$(printf '%s\n' "$failed_output" | grep -c 'Error:')" = 1 ] ||
    fail "damaged dump: the failure is reported more than once: $failed_output"
[ "$(aio_sql "select count(*) from auth.users where id = '$user_id'")" = "1" ] ||
    fail "damaged dump: the database was changed"
pass "failed restore leaves the database unchanged (one transaction)"
if docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null 2>&1; then
    fail "damaged dump: the services were started again"
fi
pass "failed restore leaves the services stopped and prints: $recovery"
case "$recovery" in
    "tivio restore "*" --yes") ;;
    *) fail "unexpected recovery command: $recovery" ;;
esac
# shellcheck disable=SC2086
docker exec "$AIO_NAME" $recovery > /dev/null || fail "the printed recovery command failed"
docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "services not back after the recovery"
session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
printf '%s' "$session" | jq -e '.access_token | length > 20' >/dev/null || fail "sign-in after the recovery: $session"
pass "printed recovery command restores the safety backup from the stopped state"
rm -rf "$CFG/config/backups/broken-dump"

# --- 4. Clean shutdown --------------------------------------------------------

# Files without their attributes (as after a restore with an older version):
# the next start repairs them (seed-avatars oneshot) before anything else.
object_name=${object_path#avatars/}
docker exec -u tivio-storage "$AIO_NAME" sh -c "find /config/storage -type f -path '*/avatars/$object_name/*' |
    while read -r f; do cp \"\$f\" \"\$f.tmp\" && mv \"\$f.tmp\" \"\$f\"; done"
case "$(storage_public_get "$AIO_URL" "$object_path" /dev/null)" in
    "200 application/octet-stream|no-cache") ;;
    *) fail "the object still answers with its own metadata without its file attributes" ;;
esac

docker stop -t 60 "$AIO_NAME" >/dev/null
cluster_state=$(docker run --rm --user 100:101 --entrypoint /nix/var/nix/profiles/default/bin/pg_controldata \
    -v "$CFG/config:/config" "$AIO_IMAGE" /config/postgres/data | sed -n 's/^Database cluster state: *//p')
[ "$cluster_state" = "shut down" ] || fail "Postgres after docker stop: $cluster_state"
pass "Postgres cleanly shut down after the restore"

# --- 5. Back: backup of the new container -> restore into the source ---------

docker start "$AIO_NAME" >/dev/null
wait_healthy "$AIO_NAME"
storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "AIO after a start with files without attributes" ||
    fail "the start did not repair the Storage file metadata"
docker logs "$AIO_NAME" 2>&1 | grep -q 'OK  Storage metadata checked for' || fail "no Storage metadata repair in the start log"
pass "container start repairs Storage files without attributes"
aio_output=$(aio backup)
aio_backup=$(printf '%s\n' "$aio_output" | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
[ -n "$aio_backup" ] && [ -f "$CFG/config/backups/$aio_backup/manifest.env" ] || fail "AIO backup was not written"
grep -qx 'CREATED_BY=aio' "$CFG/config/backups/$aio_backup/manifest.env" || fail "AIO backup is not marked CREATED_BY=aio"
pass "tivio backup in the AIO ($aio_backup)"
# One container at a time.
docker stop -t 60 "$AIO_NAME" >/dev/null

cp -R "$CFG/config/backups/$aio_backup" "$SRC/config/backups/"
docker start "$SRC_NAME" >/dev/null
wait_healthy "$SRC_NAME"
source_query "delete from auth.users where id = '$user_id'" >/dev/null
docker exec -u tivio-storage "$SRC_NAME" rm -f "/var/lib/storage/$sentinel"
docker exec "$SRC_NAME" tivio restore "$aio_backup" --yes >/dev/null
[ "$(source_query "select count(*) from auth.users where id = '$user_id'")" = "1" ] || fail "AIO backup: user not restored into the source"
[ "$(docker exec -u tivio-storage "$SRC_NAME" cat "/var/lib/storage/$sentinel")" = "migrate fixture" ] ||
    fail "AIO backup: Storage file not restored into the source"
storage_expect_object "$public_url" "$object_path" "$object_file" image/png "$object_cache" "source after the AIO backup" ||
    fail "object GET on the source after restoring the AIO backup"
pass "AIO backup restored into the source (object served with its Content-Type)"

source_query "delete from auth.users where id = '$user_id'" >/dev/null
storage_delete "$public_url" "$service_key" "$object_path"
docker exec -u tivio-storage "$SRC_NAME" rm -f "/var/lib/storage/$sentinel"
echo "OK  All-in-One -> new All-in-One -> back: backup and restore"
