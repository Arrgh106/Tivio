#!/bin/sh
# Upgrade test: an existing installation updated in place, the way the
# Unraid template updates it: the container is recreated from the new image
# on the same /config (replaces the Compose upgrade test,
# smoke-compose-upgrade.sh).
#
#  1. The previous published image (AIO_PREVIOUS_IMAGE) starts with an empty
#     /config: a fixture account (signed in, with a refresh token, super
#     admin with a source of its own), a Tivio web session, a profile, a
#     Storage file, an object uploaded through the Storage API, the answer
#     of /graphql/v1 and a backup of that version; then docker stop
#     (Postgres cleanly shut down).
#  2. The image under test (AIO_IMAGE) starts on the same /config: healthy,
#     no Postgres recovery and no warning in its log, every migration of this
#     checkout applied, the full schema asserts (tests/assert-schema.sh, the
#     catalog avatars included), tivio doctor. The database: every extension
#     at the version of the new image (tivio_update_extensions), the API
#     roles' settings as before, supabase_admin needs its password on the
#     Unix socket too. The database passwords: the previous version's
#     services shared POSTGRES_PASSWORD; now secrets.env has a password per
#     service, each role signs in with its own and no longer with
#     POSTGRES_PASSWORD, and no service process but the database's has it.
#  3. The data of the old version: setup mode (the Root account is set up
#     over HTTP with the code of tivio setup-code, the same as in the log);
#     the former super admin (tivio.instance_admins) has no administration
#     any more and keeps its source; the account signs in with its password,
#     its access and refresh token and the Tivio session still work (devices
#     stay signed in), its add-ons and profile, the Storage file, the object
#     with its Content-Type and Cache-Control and a catalog avatar are there,
#     /graphql/v1 answers as before.
#  4. Backup and restore with the new image: a new backup restores the
#     deleted account and file; the backup of the old version restores too
#     when it has the same migration count, otherwise the restore refuses it
#     before any change. Afterwards every service role still signs in with
#     its own password.
#  5. Rollback on the same /config: tivio prepare-rollback gives the service
#     roles POSTGRES_PASSWORD again; the image before the services' own
#     passwords (AIO_ROLLBACK_IMAGE) then starts healthy, and Auth, REST and
#     Storage work.
#
# The previous image is pinned by digest: the manifest index (linux/amd64 and
# linux/arm64) of ghcr.io/arrgh106/tivio at commit cb16298 (supabase/postgres
# 17.6.1.084, the last image before 17.12). A digest cannot move, so every run
# upgrades from the same, known version, independent of what main published
# last; re-pin it to a newer ghcr.io/arrgh106/tivio@sha256:... index digest
# (docker buildx imagetools inspect, the "Digest:" line, not one of its
# manifests) after a release whose upgrade path matters.
#
#   AIO_IMAGE=tivio:local ./tests/smoke-aio-upgrade.sh
# AIO_PORT (default 18680) is the host port (127.0.0.1).
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"
. "$ROOT/tests/lib/storage-object.sh"
. "$ROOT/tests/lib/start-log.sh"
. "$ROOT/tests/lib/root-setup.sh"

AIO_IMAGE=${AIO_IMAGE:?set AIO_IMAGE to the All-in-One image to test}
AIO_PREVIOUS_IMAGE=${AIO_PREVIOUS_IMAGE:-ghcr.io/arrgh106/tivio@sha256:792ff95af1ad0bd035a5b61c845826daaf876b1c00b215f3a23eabb038e3449e}
# The image of step 5 (rollback): the last image before the services' own
# database passwords, pinned by digest like AIO_PREVIOUS_IMAGE (commit
# ba4afdd, supabase/postgres 17.12).
AIO_ROLLBACK_IMAGE=${AIO_ROLLBACK_IMAGE:-ghcr.io/arrgh106/tivio@sha256:e8734362b766f9354244ccd5f75db656fc66f039265d48dec10720ed594a1864}
AIO_PORT=${AIO_PORT:-18680}
AIO_NAME=tivio-aio-upgrade-smoke
AIO_URL="http://127.0.0.1:$AIO_PORT"

fail() {
    echo "FAIL $*" >&2
    exit 1
}
pass() {
    echo "PASS $*"
}

command -v jq >/dev/null 2>&1 || fail "jq is required"

CFG=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-upgrade.XXXXXX")
# /config gets owners of the container users (Postgres data); remove it from
# inside a container.
cleanup() {
    status=$?
    if [ "$status" -ne 0 ]; then
        echo "--- AIO log (last lines)" >&2
        docker logs --tail 80 "$AIO_NAME" 2>&1 | grep -v '^{"level":"info"' >&2 || true
    fi
    docker rm -f "$AIO_NAME" >/dev/null 2>&1 || true
    docker run --rm --entrypoint /bin/rm -v "$CFG:/cleanup" "$AIO_IMAGE" -rf /cleanup/config >/dev/null 2>&1 || true
    rm -rf "$CFG"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$CFG/config"

# start IMAGE: the container on /config, public sign-up on (the fixture
# account signs up).
start() {
    docker run -d --name "$AIO_NAME" \
        -p "127.0.0.1:$AIO_PORT:80" \
        -v "$CFG/config:/config" \
        -e PUID="$(id -u)" -e PGID="$(id -g)" \
        -e TIVIO_PUBLIC_URL="$AIO_URL" \
        -e TIVIO_PROXY_HOPS=1 \
        -e DISABLE_SIGNUP=false \
        "$1" >/dev/null
}

wait_healthy() {
    tries=0
    while :; do
        state=$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$AIO_NAME")
        case "$state" in
            "running healthy") return 0 ;;
            exited*) fail "AIO container exited ($state)" ;;
        esac
        tries=$((tries + 1))
        [ "$tries" -lt 200 ] || fail "AIO container not healthy after 10 minutes ($state)"
        sleep 3
    done
}

env_value() {
    grep "^$1=" "$CFG/aio.env" | tail -n 1 | cut -d= -f2-
}

aio_sql() {
    docker exec -e PGPASSWORD="$(env_value POSTGRES_PASSWORD)" "$AIO_NAME" \
        psql -h /var/run/postgresql -U supabase_admin -d "$(env_value POSTGRES_DB)" -Atc "$1"
}

# auth_post URL BODY: POST to GoTrue with the publishable key.
auth_post() {
    curl -sS -X POST \
        -H "apikey: $anon_key" \
        -H "Content-Type: application/json" \
        --data "$2" \
        "$1"
}

# rpc NAME BODY: a PostgREST function call as the fixture account.
rpc() {
    curl -fsS -X POST \
        -H "apikey: $anon_key" \
        -H "Authorization: Bearer $access_token" \
        -H "Content-Type: application/json" \
        --data "$2" \
        "$AIO_URL/rest/v1/rpc/$1"
}

# graphql_answer: the answer of /graphql/v1 (pg_graphql through PostgREST) to
# the publishable key.
graphql_answer() {
    curl -sS -X POST \
        -H "apikey: $anon_key" \
        -H "Content-Type: application/json" \
        --data '{"query":"{ __typename }"}' \
        "$AIO_URL/graphql/v1"
}

# catalog_avatar_ok WHAT: a catalog avatar (seed-avatars) is served publicly.
catalog_avatar_ok() {
    avatar_type=$(curl -fsS -o /dev/null -w '%{content_type}' \
        "$AIO_URL/storage/v1/object/public/avatars/avatar_linear_navy_v3.png") ||
        fail "$1: catalog avatar GET"
    [ "$avatar_type" = image/png ] || fail "$1: catalog avatar Content-Type $avatar_type"
}

# role_settings: the settings of the roles PostgREST and the API requests use.
role_settings() {
    aio_sql "select r.rolname || ' ' || array_to_string(s.setconfig, ',') from pg_db_role_setting s join pg_roles r on r.oid = s.setrole where r.rolname in ('authenticator', 'anon', 'authenticated', 'service_role') and s.setdatabase = 0 order by 1"
}

# role_logins: for each service role, "ROLE=OWN,ADMIN" over TCP on loopback
# (where the services connect): OWN is current_user with the role's own
# secret from secrets.env (none: that secret does not exist), ADMIN whether
# POSTGRES_PASSWORD signs it in.
role_logins() {
    docker exec "$AIO_NAME" sh -c '
        get() { grep "^$1=" /config/secrets.env | tail -n 1 | cut -d= -f2-; }
        admin=$(get POSTGRES_PASSWORD)
        for pair in supabase_auth_admin:AUTH_DB_PASSWORD authenticator:REST_DB_PASSWORD supabase_storage_admin:STORAGE_DB_PASSWORD; do
            role=${pair%%:*}
            own_password=$(get "${pair#*:}")
            if [ -z "$own_password" ]; then
                own=none
            else
                own=$(PGPASSWORD=$own_password psql -w -h 127.0.0.1 -U "$role" -d postgres -Atc "select current_user" 2>/dev/null) || own=refused
            fi
            if PGPASSWORD=$admin psql -w -h 127.0.0.1 -U "$role" -d postgres -Atc "select 1" >/dev/null 2>&1; then a=admin-accepted; else a=admin-refused; fi
            printf "%s=%s,%s " "$role" "$own" "$a"
        done'
}
separate_logins="supabase_auth_admin=supabase_auth_admin,admin-refused authenticator=authenticator,admin-refused supabase_storage_admin=supabase_storage_admin,admin-refused "

# admin_password_holders: the service users (not root, not postgres) with a
# process whose environment or command line holds POSTGRES_PASSWORD; each
# user reads its own processes (root may not without CAP_SYS_PTRACE), the
# password is compared here.
# Not tivio-caddy: Caddy has a file capability (ports 80/443), so its
# processes are not dumpable and not even their own user reads their
# environment; tests/unit-aio-env.sh pins what gateway and caddy get.
admin_password_holders() {
    holders_password=$(env_value POSTGRES_PASSWORD)
    [ -n "$holders_password" ] || fail "no POSTGRES_PASSWORD in the resolved settings"
    for holders_user in tivio-auth tivio-rest tivio-storage tivio-imgproxy tivio-functions tivio-tivio; do
        holders_processes=$(docker exec -u "$holders_user" "$AIO_NAME" sh -c 'me=$(id -u); for d in /proc/[0-9]*; do [ "${d#/proc/}" != "$$" ] || continue; [ "$(stat -c %u "$d" 2>/dev/null)" = "$me" ] || continue; echo "== ${d#/proc/}"; tr "\0" "\n" < "$d/environ" 2>/dev/null; tr "\0" " " < "$d/cmdline" 2>/dev/null; echo; done')
        printf '%s\n' "$holders_processes" | grep -q '^== ' || fail "no process of $holders_user"
        if printf '%s\n' "$holders_processes" | grep -qF "$holders_password"; then
            printf '%s ' "$holders_user"
        fi
    done
}

# tivio_status PATH COOKIE: the HTTP status of a GET of the web UI.
tivio_status() {
    curl -sS -o /dev/null -w '%{http_code}' -H "Cookie: $2" "$AIO_URL$1"
}

docker run --rm --entrypoint /bin/sh "$AIO_PREVIOUS_IMAGE" -c "test -x /usr/local/lib/tivio-aio/init" ||
    fail "$AIO_PREVIOUS_IMAGE is not an All-in-One image"

# --- 1. The previous version: fixture and backup -------------------------------

start "$AIO_PREVIOUS_IMAGE"
wait_healthy
previous_commit=$(docker exec "$AIO_NAME" cat /usr/local/share/tivio/git-commit)
pass "previous image healthy (commit $previous_commit)"
"$ROOT/tests/lib/aio-env" "$AIO_NAME" > "$CFG/aio.env"
anon_key=$(env_value ANON_KEY)
service_key=$(env_value SERVICE_ROLE_KEY)

stamp=$(date -u +%s)
email="aio-upgrade-$stamp@example.invalid"
password="Upgrade-$(openssl rand -hex 12)"
sentinel="aio-upgrade-$stamp.txt"

status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
    -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$AIO_URL/auth/v1/signup")
case "$status" in
    200|201) ;;
    *) fail "signup on the previous version: HTTP $status" ;;
esac
session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
access_token=$(printf '%s' "$session" | jq -er .access_token) || fail "password sign-in on the previous version"
refresh_token=$(printf '%s' "$session" | jq -er .refresh_token) || fail "refresh token on the previous version"
user_id=$(aio_sql "select id from auth.users where email = '$email'")
[ -n "$user_id" ] || fail "fixture user was not created"

tivio_cookie=$(tivio_sign_in "$AIO_URL" "$email" "$password") ||
    fail "Tivio sign-in on the previous version"
tivio_signed_in "$AIO_URL" "$tivio_cookie" || fail "the Tivio session does not work on the previous version"

# The fixture account is the previous version's super admin
# (tivio.instance_admins, what the previous version's bootstrap variable
# set) and owns a
# source; the new image takes neither over: no admin, no Root source.
aio_sql "insert into tivio.instance_admins (user_id) values ('$user_id')" >/dev/null ||
    fail "fixture admin on the previous version"
admin_source=$(aio_sql "insert into tivio.sources (owner_user_id, type, name, public_url, status) values ('$user_id', 'jellyfin', 'Upgrade Jellyfin', 'https://jellyfin.example.invalid', 'accepted') returning id" | head -n 1)
[ -n "$admin_source" ] || fail "fixture source on the previous version"
[ "$(tivio_status /manage/verwaltung "$tivio_cookie")" = 200 ] ||
    fail "the fixture admin does not reach the administration on the previous version"

rpc sync_push_profiles '{"p_profiles":[{"profile_index":1,"name":"Upgrade Profile","avatar_color_hex":"#336699"}],"p_client_max_profiles":6,"p_origin_client_id":"aio-upgrade"}' >/dev/null ||
    fail "profile push on the previous version"
rpc sync_pull_profiles '{}' | jq -e '[.[] | select(.profile_index == 1 and .name == "Upgrade Profile")] | length == 1' >/dev/null ||
    fail "profile on the previous version"
catalog_avatar_ok "previous version"
previous_graphql=$(graphql_answer)
printf '%s' "$previous_graphql" | jq -e '.data.__typename == "Query"' >/dev/null ||
    fail "/graphql/v1 on the previous version: $previous_graphql"
previous_role_settings=$(role_settings)
[ -n "$previous_role_settings" ] || fail "no role settings on the previous version"
[ "$(role_logins)" = "supabase_auth_admin=none,admin-accepted authenticator=none,admin-accepted supabase_storage_admin=none,admin-accepted " ] ||
    fail "the previous version's service roles do not share POSTGRES_PASSWORD as expected: $(role_logins)"

docker exec -u tivio-storage "$AIO_NAME" sh -c "printf 'upgrade fixture' > /var/lib/storage/$sentinel"
object_path="avatars/aio-upgrade-$stamp.png"
object_file=$(ls assets/avatars/*.png | head -n 1)
object_cache="public, max-age=4244"
storage_upload "$AIO_URL" "$service_key" "$object_path" "$object_file" image/png "$object_cache" ||
    fail "object upload on the previous version"
storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "previous version" ||
    fail "object GET on the previous version"

backup_output=$(docker exec "$AIO_NAME" tivio backup) || fail "tivio backup on the previous version: $backup_output"
old_backup=$(printf '%s\n' "$backup_output" | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
[ -n "$old_backup" ] && [ -f "$CFG/config/backups/$old_backup/manifest.env" ] || fail "backup of the previous version was not written"
pass "fixture and backup on the previous version ($old_backup)"

docker stop -t 60 "$AIO_NAME" >/dev/null
exit_code=$(docker inspect -f '{{.State.ExitCode}}' "$AIO_NAME")
[ "$exit_code" = 0 ] || fail "previous version: exit code $exit_code after docker stop"
cluster_state=$(docker run --rm --user 100:101 --entrypoint /nix/var/nix/profiles/default/bin/pg_controldata \
    -v "$CFG/config:/config" "$AIO_IMAGE" /config/postgres/data | sed -n 's/^Database cluster state: *//p')
[ "$cluster_state" = "shut down" ] || fail "previous version: Postgres after docker stop: $cluster_state"
docker rm "$AIO_NAME" >/dev/null
pass "previous version stopped cleanly"

# --- 2. The new image on the same /config ---------------------------------------

start "$AIO_IMAGE"
wait_healthy
pass "new image healthy on the /config of the previous version"
# A cluster in state "shut down" starts without recovery; Postgres runs with
# log_min_messages=fatal, so also look for anything about it in the log, and
# for warnings (tests/lib/start-log.sh: plain-text lines only, so GoTrue's
# migration names such as add_recovery_codes_tables do not count).
if docker logs "$AIO_NAME" 2>&1 | start_log_problems; then
    fail "the start of the new image logged recovery or a warning"
fi
pass "no recovery and no warning in the log of the new image"
"$ROOT/tests/lib/aio-env" "$AIO_NAME" > "$CFG/aio.env"
[ "$(env_value ANON_KEY)" = "$anon_key" ] && [ "$(env_value SERVICE_ROLE_KEY)" = "$service_key" ] ||
    fail "the keys changed with the upgrade"

expected_migrations=$(find database/migrations -maxdepth 1 -name '*.sql' | wc -l | tr -d ' ')
[ "$(aio_sql "select count(*) from tivio_migrations.schema_migrations")" = "$expected_migrations" ] ||
    fail "the new image did not apply every migration ($expected_migrations)"
pass "every migration applied ($expected_migrations)"

TIVIO_ENV_FILE="$CFG/aio.env" TIVIO_EXEC="$ROOT/tests/lib/aio-exec" TIVIO_AIO_CONTAINER=$AIO_NAME \
    ./tests/assert-schema.sh || fail "schema after the upgrade"
docker exec "$AIO_NAME" tivio doctor >/dev/null || fail "tivio doctor after the upgrade"
pass "schema asserts and tivio doctor after the upgrade"

outdated=$(aio_sql "select string_agg(e.extname || ' ' || e.extversion || ' (image ' || a.default_version || ')', ', ') from pg_extension e join pg_available_extensions a on a.name = e.extname where a.default_version is not null and e.extversion <> a.default_version")
[ -z "$outdated" ] || fail "extensions not at the version of the new image: $outdated"
[ "$(aio_sql "select count(*) from pg_extension where extname = 'pg_graphql'")" = 1 ] || fail "pg_graphql is not installed after the upgrade"
[ "$(aio_sql "select pg_has_role('postgres', 'supabase_privileged_role', 'member')")" = t ] ||
    fail "postgres is not a member of supabase_privileged_role (supautils.privileged_role)"
[ "$(role_settings)" = "$previous_role_settings" ] ||
    fail "the API role settings changed: $(role_settings) (before: $previous_role_settings)"
pass "extensions at the versions of the new image ($(aio_sql "select string_agg(extname || ' ' || extversion, ', ' order by extname) from pg_extension")), API role settings unchanged"

# Every service user reaches the Unix socket: supabase_admin needs its
# password there (pg_hba.conf of the image, aio/Dockerfile).
if output=$(docker exec -u tivio-storage "$AIO_NAME" psql -w -h /var/run/postgresql -U supabase_admin -d postgres -Atc "select 1" 2>&1); then
    fail "supabase_admin signs in on the Unix socket without a password"
fi
printf '%s' "$output" | grep -q 'password' || fail "socket sign-in of supabase_admin refused for another reason: $output"
pass "supabase_admin on the Unix socket only with its password"

for key in AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD; do
    printf '%s' "$(env_value "$key")" | grep -qx '[0-9a-f]\{48\}' || fail "$key was not generated with the upgrade"
done
[ "$(for key in POSTGRES_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD TIVIO_DB_PASSWORD; do env_value "$key"; done | sort -u | wc -l | tr -d ' ')" = 5 ] ||
    fail "the database passwords are not all different"
docker logs "$AIO_NAME" 2>&1 | grep -q 'generated secrets in /config/secrets.env: AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD$' ||
    fail "the start did not report the generated database passwords"
for key in POSTGRES_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD TIVIO_DB_PASSWORD; do
    docker logs "$AIO_NAME" 2>&1 | grep -qF "$(env_value "$key")" && fail "$key is in the log"
done
[ "$(role_logins)" = "$separate_logins" ] || fail "service roles after the upgrade: $(role_logins)"
holders=$(admin_password_holders)
[ -z "$holders" ] || fail "service processes with POSTGRES_PASSWORD after the upgrade: $holders"
pass "own database password per service (generated, not logged); the roles refuse POSTGRES_PASSWORD, no service process has it"

# --- 3. The data of the previous version ----------------------------------------

session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
printf '%s' "$session" | jq -e '.access_token | length > 20' >/dev/null || fail "password sign-in after the upgrade: $session"
user=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/auth/v1/user") ||
    fail "the access token of the previous version is not accepted"
[ "$(printf '%s' "$user" | jq -r .id)" = "$user_id" ] || fail "the access token names another user"
refreshed=$(auth_post "$AIO_URL/auth/v1/token?grant_type=refresh_token" "{\"refresh_token\":\"$refresh_token\"}")
printf '%s' "$refreshed" | jq -e '.access_token | length > 20' >/dev/null || fail "the refresh token does not work after the upgrade: $refreshed"
# No Root yet: setup mode, also for the session of the former admin; the
# admin flag and its table are gone, the source stays the account's.
[ "$(tivio_redirect "$AIO_URL/manage/anmelden" "$tivio_cookie")" = "303 /manage/einrichtung" ] ||
    fail "the new image is not in setup mode: $(tivio_redirect "$AIO_URL/manage/anmelden" "$tivio_cookie")"
[ "$(aio_sql "select to_regclass('tivio.instance_admins') is null and not exists (select 1 from tivio_private.root_account)")" = t ] ||
    fail "the admin table or a Root account exists after the upgrade"
[ "$(aio_sql "select owner_user_id from tivio.sources where id = '$admin_source'")" = "$user_id" ] ||
    fail "the source of the former admin changed its owner"
pass "setup mode after the upgrade; no admin left, the former admin's source stays its own"
root_password="Root-$(openssl rand -hex 16)"
root_cookie=$(tivio_root_setup "$AIO_URL" "$AIO_NAME" root "$root_password") || fail "Root setup after the upgrade"
[ "$(tivio_status /manage/verwaltung "$root_cookie")" = 200 ] || fail "Root does not reach the administration"
pass "Root set up over HTTP (code of tivio setup-code = code in the log)"

tivio_signed_in "$AIO_URL" "tivio_session=not-a-session" && fail "the new image accepts any Tivio session cookie"
tivio_signed_in "$AIO_URL" "$tivio_cookie" || fail "the Tivio session of the previous version is not accepted"
for path in /manage/verwaltung /manage/verwaltung/konten /manage/verwaltung/quellen "/manage/verwaltung/quellen/$admin_source"; do
    status=$(tivio_status "$path" "$tivio_cookie")
    [ "$status" = 404 ] || fail "the former admin still reaches $path: HTTP $status"
done
pass "account signs in; access token, refresh token and Tivio session of the previous version still work; the former admin has no administration"

rpc sync_pull_profiles '{}' | jq -e '[.[] | select(.profile_index == 1 and .name == "Upgrade Profile")] | length == 1' >/dev/null ||
    fail "profile of the previous version after the upgrade"
catalog_avatar_ok "after the upgrade"
graphql=$(graphql_answer)
[ "$graphql" = "$previous_graphql" ] || fail "/graphql/v1 answers otherwise after the upgrade: $graphql (before: $previous_graphql)"
pass "profile, catalog avatar and /graphql/v1 as before"

addons=$(curl -fsS -H "apikey: $anon_key" -H "Authorization: Bearer $access_token" "$AIO_URL/rest/v1/addons?select=id" | jq length)
[ "$addons" = "2" ] || fail "fixture add-ons after the upgrade: $addons"
[ "$(docker exec -u tivio-storage "$AIO_NAME" cat "/var/lib/storage/$sentinel")" = "upgrade fixture" ] ||
    fail "Storage file lost with the upgrade"
storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "after the upgrade" ||
    fail "object GET after the upgrade"
pass "add-ons, Storage file and object (its Content-Type and Cache-Control) kept"

# --- 4. Backup and restore with the new image -----------------------------------

backup_output=$(docker exec "$AIO_NAME" tivio backup) || fail "tivio backup after the upgrade: $backup_output"
new_backup=$(printf '%s\n' "$backup_output" | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
[ -n "$new_backup" ] && [ -f "$CFG/config/backups/$new_backup/manifest.env" ] || fail "backup after the upgrade was not written"
grep -q '^KEY_FINGERPRINT=v1:' "$CFG/config/backups/$new_backup/manifest.env" || fail "backup after the upgrade has no key fingerprint"
# The object metadata of the Storage files (extended attributes), in both
# backups (the former Compose upgrade test asserted it on its backups).
for backup in "$old_backup" "$new_backup"; do
    grep -q '^{"format":"tivio-storage-xattrs","version":1}$' "$CFG/config/backups/$backup/storage-xattrs.jsonl" ||
        fail "$backup: the backup has no Storage metadata (storage-xattrs.jsonl)"
done

# drop_fixture: the account and the Storage file are gone.
drop_fixture() {
    aio_sql "delete from auth.users where id = '$user_id'" >/dev/null
    docker exec -u tivio-storage "$AIO_NAME" rm -f "/var/lib/storage/$sentinel"
    [ "$(aio_sql "select count(*) from auth.users where id = '$user_id'")" = "0" ] || fail "fixture user was not deleted"
}
# fixture_restored WHAT: the account, its add-ons, the file and the object.
fixture_restored() {
    [ "$(aio_sql "select count(*) from auth.users where id = '$user_id'")" = "1" ] || fail "$1: user not restored"
    [ "$(aio_sql "select count(*) from public.addons where user_id = '$user_id'")" = "2" ] || fail "$1: add-ons not restored"
    [ "$(aio_sql "select count(*) from public.profiles where user_id = '$user_id' and name = 'Upgrade Profile'")" = "1" ] || fail "$1: profile not restored"
    [ "$(docker exec -u tivio-storage "$AIO_NAME" cat "/var/lib/storage/$sentinel")" = "upgrade fixture" ] ||
        fail "$1: Storage file not restored"
    storage_expect_object "$AIO_URL" "$object_path" "$object_file" image/png "$object_cache" "$1" ||
        fail "$1: object GET"
    session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$email\",\"password\":\"$password\"}")
    printf '%s' "$session" | jq -e '.access_token | length > 20' >/dev/null || fail "$1: sign-in: $session"
}

drop_fixture
docker exec "$AIO_NAME" tivio restore "$new_backup" --yes >/dev/null || fail "tivio restore of the backup after the upgrade"
fixture_restored "restore of the backup after the upgrade"
pass "backup and restore with the new image ($new_backup)"

old_count=$(sed -n 's/^MIGRATION_COUNT=//p' "$CFG/config/backups/$old_backup/manifest.env")
drop_fixture
if [ "$old_count" = "$expected_migrations" ]; then
    docker exec "$AIO_NAME" tivio restore "$old_backup" --yes >/dev/null || fail "tivio restore of the backup of the previous version"
    fixture_restored "restore of the backup of the previous version"
    pass "backup of the previous version restored by the new image ($old_backup)"
else
    if output=$(docker exec "$AIO_NAME" tivio restore "$old_backup" --yes 2>&1); then
        fail "restore of a backup with $old_count migrations succeeded on $expected_migrations"
    fi
    printf '%s' "$output" | grep -Fq "backup has $old_count migrations" || fail "backup of the previous version: unexpected output: $output"
    [ "$(aio_sql "select count(*) from auth.users where id = '$user_id'")" = "0" ] || fail "refused restore changed the data"
    docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "refused restore stopped the services"
    pass "backup of the previous version ($old_count migrations) refused before any change"
fi

[ "$(role_logins)" = "$separate_logins" ] || fail "service roles after the restores: $(role_logins)"
pass "every service role signs in with its own password after the restores"

# --- 5. Back to the image before the services' own passwords ----------------

if docker exec "$AIO_NAME" tivio prepare-rollback >/dev/null 2>&1; then
    fail "prepare-rollback ran without --yes"
fi
output=$(docker exec "$AIO_NAME" tivio prepare-rollback --yes 2>&1) || fail "tivio prepare-rollback: $output"
printf '%s\n' "$output" | grep -q 'start the older image' || fail "prepare-rollback says what to do next: $output"
for key in POSTGRES_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD; do
    printf '%s' "$output" | grep -qF "$(env_value "$key")" && fail "prepare-rollback prints $key"
done
[ "$(role_logins)" = "supabase_auth_admin=refused,admin-accepted authenticator=refused,admin-accepted supabase_storage_admin=refused,admin-accepted " ] ||
    fail "service roles after prepare-rollback: $(role_logins)"
docker stop -t 60 "$AIO_NAME" >/dev/null
docker rm "$AIO_NAME" >/dev/null
start "$AIO_ROLLBACK_IMAGE"
wait_healthy
rollback_email="aio-rollback-$stamp@example.invalid"
status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
    -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" -H "Content-Type: application/json" \
    --data "{\"email\":\"$rollback_email\",\"password\":\"$password\"}" \
    "$AIO_URL/auth/v1/signup")
case "$status" in
    200|201) ;;
    *) fail "signup after the rollback: HTTP $status" ;;
esac
session=$(auth_post "$AIO_URL/auth/v1/token?grant_type=password" "{\"email\":\"$rollback_email\",\"password\":\"$password\"}")
access_token=$(printf '%s' "$session" | jq -er .access_token) || fail "sign-in after the rollback: $session"
rpc sync_pull_profiles '{}' >/dev/null || fail "REST API after the rollback"
catalog_avatar_ok "after the rollback"
docker exec "$AIO_NAME" tivio doctor >/dev/null || fail "tivio doctor of the older image after the rollback"
pass "prepare-rollback, then $(docker exec "$AIO_NAME" cat /usr/local/share/tivio/git-commit | cut -c1-7) starts healthy on the same /config: sign-up, sign-in, REST, Storage, doctor"

docker exec "$AIO_NAME" /usr/local/lib/tivio-aio/healthcheck >/dev/null || fail "AIO not healthy after the test"
echo "OK  upgrade $previous_commit -> $(git rev-parse --short HEAD 2>/dev/null || echo this checkout): data, sign-in, avatars, backup and restore"
