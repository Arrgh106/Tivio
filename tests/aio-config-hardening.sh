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
#   S5: PUID's POSIX ACLs (default ACLs on /config and on folders made in
#       advance) and PUID processes inside them never reach the services.
#   T1/T2: the setup code file of the Root account belongs to tivio-tivio
#       (its own tree /config/tivio); tivio setup-code never follows a link
#       there as root.
#   N1-N4: normal states boot: the real server's layout, a changed PUID,
#       folders made in advance (99:100, empty), a backup and restore.
#   S4: a non-empty tree of PUID (or a host user) in place of postgres,
#       caddy, storage or cache, and PUID's files inside a service's tree,
#       are refused and keep their owner. M10: the host command named in
#       the refusal makes a copied /config start. M8: without the service
#       users the start stops. M9: a very deep tree in backups/.
#   X1: config-dirs.js and storage-xattrs.js load Tivio's own pinned
#       fs-xattr (root's, not writable by a service), never the Storage
#       service's node_modules.
#   L1: a symbolic link (or a directory) in place of secrets.env,
#       overrides.env, import.env, import.env.done or imported.env stops
#       init before root chowns, chmods or reads the link target.
#   U1: a user file of root or of a service user (moved there by PUID) is
#       not handed to PUID: the start stops, the file stays as it was.
#   A1: config-dirs.js removes the ACLs of a service directory after its
#       owner and before its mode (traced), and none is left.
#   P1-P5: database passwords: no service process but the database's has
#       POSTGRES_PASSWORD (environment or command line), each service role
#       signs in with its own password from secrets.env and refuses
#       POSTGRES_PASSWORD, none of them is in the log; an installation from
#       before (roles on POSTGRES_PASSWORD, secrets missing) gets them on
#       the next start. pgbouncer and supabase_functions_admin (unused)
#       have no password. P6: a role password with other characters than
#       letters and digits stops init. P7: after tivio prepare-rollback, tivio
#       backup refuses (services stopped) and a tivio restore (no restart)
#       brings the services back with their own passwords.
# Usage: AIO_IMAGE=tivio:local tests/aio-config-hardening.sh
# Needs docker and a built image (aio/build.sh --load). Uses alpine:3.20 to
# remove files owned by the container's users.
set -uo pipefail
REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
IMG=${AIO_IMAGE:-tivio:local}
NAME=tivio-aio-hardening-$$
BASE=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-hardening.XXXXXX")
CFG=$BASE/config
W=$BASE/repo
cleanup() {
    docker rm -f "$NAME" "$NAME-pre" "$NAME-acl" "$NAME-in-pg" "$NAME-in-caddy" >/dev/null 2>&1
    docker run --rm -v "$BASE:/b" alpine:3.20 rm -rf /b/config /b/pre /b/acl /b/trace >/dev/null 2>&1
    rm -rf "$BASE"
}
trap cleanup EXIT
mkdir -p "$CFG" "$W"
fails=0
ok() { if [ "$2" = "$3" ]; then echo "PASS $1"; else echo "FAIL $1: expected [$2] got [$3]"; fails=1; fi; }
# A full settings file of another installation: every key of the defaults,
# the secrets generated (aio/lib/secrets.sh).
cp "$REPO/aio/defaults.env" "$W/.env"
(die() { echo "Error: $*" >&2; exit 1; }; . "$REPO/aio/lib/env.sh"; . "$REPO/aio/lib/secrets.sh"; tivio_fill_secrets "$W/.env") || exit 1
# Plus keys of a former Compose .env, which are no settings here (the
# database address is init's own).
{ cat "$W/.env"; echo "PATH=/config/evil"; echo "BAR_UNKNOWN=2"; echo "POSTGRES_HOST=evil"; echo "POSTGRES_PORT=1"; echo "KONG_HTTP_PORT=8000"; } > "$CFG/import.env"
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
ok "I1 former Compose keys: runtime.env keeps init's database address" "POSTGRES_HOST='db'|POSTGRES_PORT='5432'|0" "$(docker exec "$NAME" sh -c "grep '^POSTGRES_HOST=' /run/tivio/runtime.env; grep '^POSTGRES_PORT=' /run/tivio/runtime.env; grep -c '^KONG_HTTP_PORT=' /run/tivio/runtime.env" | paste -sd'|' -)"
ok "I1 former Compose keys not in imported.env" "0" "$(docker exec "$NAME" sh -c "grep -cE '^(POSTGRES_HOST|POSTGRES_PORT|KONG_HTTP_PORT)=' /config/imported.env")"
ok "I1 former Compose keys skipped with a warning each" "3" "$(docker logs "$NAME" 2>&1 | grep -cE 'ignoring unknown setting (POSTGRES_HOST|POSTGRES_PORT|KONG_HTTP_PORT) in /config/import.env')"
ok "I1 warnings name the keys only" "0" "$(docker logs "$NAME" 2>&1 | grep -c '/config/evil')"
ok "allowed override still applies (GoTrue)" "GOTRUE_SMTP_SENDER_NAME=OverrideCheck" "$(docker exec -u tivio-auth "$NAME" sh -c 'pid=$(ps -o pid,user | awk "\$2 ~ /^tivio-au/ {print \$1; exit}"); tr "\0" "\n" < /proc/$pid/environ | grep ^GOTRUE_SMTP_SENDER_NAME=')"
ok "PATH of the migrate script's world unchanged (tivio env)" "PATH=/command:/nix/var/nix/profiles/default/bin:/usr/lib/postgresql/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" "$(docker exec -u tivio-tivio "$NAME" sh -c 'pid=$(ps -o pid,user | awk "\$2 ~ /^tivio-ti/ {print \$1; exit}"); tr "\0" "\n" < /proc/$pid/environ | grep ^PATH=')"

# P1-P5: database passwords. POSTGRES_PASSWORD (supabase_admin and postgres,
# superusers) reaches the database service alone; GoTrue, PostgREST, Storage
# and Tivio log in with their own roles and passwords from secrets.env.
# secret KEY: a value of secrets.env (read as root in a helper container).
secret() { docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "grep '^$1=' /config/secrets.env | tail -n 1 | cut -d= -f2-"; }
# service_processes USER: the environment and command line of every process
# of USER (read as that user: root may not read them without
# CAP_SYS_PTRACE), one "== PID" header each; not the reading shell itself.
# Not tivio-caddy: Caddy has a file capability (ports 80/443), so its
# processes are not dumpable and not even their own user reads their
# environment; tests/unit-aio-env.sh pins what gateway and caddy get.
service_processes() {
    docker exec -u "$1" "$NAME" sh -c 'me=$(id -u); for d in /proc/[0-9]*; do [ "${d#/proc/}" != "$$" ] || continue; [ "$(stat -c %u "$d" 2>/dev/null)" = "$me" ] || continue; echo "== ${d#/proc/}"; tr "\0" "\n" < "$d/environ" 2>/dev/null; tr "\0" " " < "$d/cmdline" 2>/dev/null; echo; done'
}
# role_logins: for each service role, "ROLE=OWN,ADMIN": OWN is the role's
# current_user with its own secret, ADMIN whether POSTGRES_PASSWORD signs it
# in, both over TCP on loopback (where the services connect).
role_logins() {
    docker exec "$NAME" sh -c '
        get() { grep "^$1=" /config/secrets.env | tail -n 1 | cut -d= -f2-; }
        admin=$(get POSTGRES_PASSWORD)
        for pair in supabase_auth_admin:AUTH_DB_PASSWORD authenticator:REST_DB_PASSWORD supabase_storage_admin:STORAGE_DB_PASSWORD tivio_app:TIVIO_DB_PASSWORD; do
            role=${pair%%:*}
            own=$(PGPASSWORD=$(get "${pair#*:}") psql -w -h 127.0.0.1 -U "$role" -d postgres -Atc "select current_user" 2>/dev/null) || own=refused
            if PGPASSWORD=$admin psql -w -h 127.0.0.1 -U "$role" -d postgres -Atc "select 1" >/dev/null 2>&1; then a=admin-accepted; else a=admin-refused; fi
            printf "%s=%s,%s " "$role" "$own" "$a"
        done'
}
# unused_roles: the login roles no service uses, "ROLE=PASSWORD,ADMIN":
# PASSWORD is NULL without one, ADMIN whether POSTGRES_PASSWORD signs it in.
unused_roles() {
    docker exec "$NAME" sh -c '
        PGPASSWORD=$(grep "^POSTGRES_PASSWORD=" /config/secrets.env | tail -n 1 | cut -d= -f2-) && export PGPASSWORD
        for role in pgbouncer supabase_functions_admin; do
            stored=$(psql -h /var/run/postgresql -U supabase_admin -d postgres -Atc "select case when rolpassword is null then '"'"'NULL'"'"' else '"'"'set'"'"' end from pg_authid where rolname = '"'"'$role'"'"'")
            if psql -w -h 127.0.0.1 -U "$role" -d postgres -Atc "select 1" >/dev/null 2>&1; then a=admin-accepted; else a=admin-refused; fi
            printf "%s=%s,%s " "$role" "$stored" "$a"
        done'
}
expected_unused="pgbouncer=NULL,admin-refused supabase_functions_admin=NULL,admin-refused "
expected_logins="supabase_auth_admin=supabase_auth_admin,admin-refused authenticator=authenticator,admin-refused supabase_storage_admin=supabase_storage_admin,admin-refused tivio_app=tivio_app,admin-refused "
admin_password=$(secret POSTGRES_PASSWORD)
ok "P1 POSTGRES_PASSWORD is set" "48" "${#admin_password}"
for service_user in tivio-auth:AUTH_DB_PASSWORD tivio-rest:REST_DB_PASSWORD tivio-storage:STORAGE_DB_PASSWORD tivio-tivio:TIVIO_DB_PASSWORD tivio-functions: tivio-imgproxy:; do
    processes=$(service_processes "${service_user%%:*}")
    own_password=""
    [ -z "${service_user#*:}" ] || own_password=$(secret "${service_user#*:}")
    own="none"
    if [ -n "$own_password" ]; then
        own=$(printf '%s\n' "$processes" | grep -qF "$own_password" && echo own || echo missing)
    fi
    ok "P1 ${service_user%%:*}: runs, has no POSTGRES_PASSWORD (environment, command line)${own_password:+, has its own password}" \
        "running|0|$([ -n "$own_password" ] && echo own || echo none)" \
        "$([ "$(printf '%s\n' "$processes" | grep -c '^== ')" -gt 0 ] && echo running || echo none)|$(printf '%s\n' "$processes" | grep -cF "$admin_password")|$own"
done
ok "P2 each service role signs in with its own password, not with POSTGRES_PASSWORD" "$expected_logins" "$(role_logins)"
ok "P2 pgbouncer and supabase_functions_admin have no password" "$expected_unused" "$(unused_roles)"
ok "P3 the database passwords are 48 hex digits and all different" "5|5" "$(for key in POSTGRES_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD TIVIO_DB_PASSWORD; do secret "$key"; done | grep -cx '[0-9a-f]\{48\}')|$(for key in POSTGRES_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD TIVIO_DB_PASSWORD; do secret "$key"; done | sort -u | wc -l | tr -d ' ')"
db_secrets_in_log() {
    log=$(docker logs "$NAME" 2>&1)
    for key in POSTGRES_PASSWORD AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD TIVIO_DB_PASSWORD; do
        value=$(secret "$key")
        [ -n "$value" ] && printf '%s' "$log" | grep -qF "$value" && echo "$key"
    done
}
ok "P4 no database password in the log" "" "$(db_secrets_in_log)"
docker exec "$NAME" sh -c '
    PGPASSWORD=$(grep "^POSTGRES_PASSWORD=" /config/secrets.env | tail -n 1 | cut -d= -f2-) && export PGPASSWORD
    printf "%s\n" "\\set pw $PGPASSWORD" "ALTER ROLE supabase_auth_admin PASSWORD :'"'"'pw'"'"';" "ALTER ROLE authenticator PASSWORD :'"'"'pw'"'"';" "ALTER ROLE supabase_storage_admin PASSWORD :'"'"'pw'"'"';" "ALTER ROLE pgbouncer PASSWORD :'"'"'pw'"'"';" "ALTER ROLE supabase_functions_admin PASSWORD :'"'"'pw'"'"';" |
        psql -q -h /var/run/postgresql -U supabase_admin -d postgres -v ON_ERROR_STOP=1'
ok "P5 setup: the roles have POSTGRES_PASSWORD again (as before this version)" "admin-accepted" "$(role_logins | tr ' ' '\n' | grep '^supabase_auth_admin=' | cut -d, -f2)"
docker stop -t 30 "$NAME" >/dev/null
# P5: an installation from before these secrets: secrets.env without them,
# the roles still with POSTGRES_PASSWORD (as the first initialisation and
# every older version left them). The next start generates the secrets and
# moves the roles to them before the services start.
old_auth_password=$(secret AUTH_DB_PASSWORD)
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "sed -i '/^AUTH_DB_PASSWORD=/d; /^REST_DB_PASSWORD=/d; /^STORAGE_DB_PASSWORD=/d' /config/secrets.env && chown 99:100 /config/secrets.env"
docker start "$NAME" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "restart healthy, still no planted program ran" "running healthy|" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")|$(ls "$CFG" | grep PWNED)"
ok "P5 the missing database passwords were generated (names only in the log)" "1|3" "$(docker logs "$NAME" 2>&1 | grep -c 'generated secrets in /config/secrets.env: AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD$')|$(for key in AUTH_DB_PASSWORD REST_DB_PASSWORD STORAGE_DB_PASSWORD; do secret "$key"; done | grep -cx '[0-9a-f]\{48\}')"
ok "P5 GoTrue's role has a new password" "new" "$([ "$(secret AUTH_DB_PASSWORD)" != "$old_auth_password" ] && echo new || echo same)"
ok "P5 each service role signs in with its own password, not with POSTGRES_PASSWORD" "$expected_logins" "$(role_logins)"
ok "P5 pgbouncer and supabase_functions_admin have no password again" "$expected_unused" "$(unused_roles)"
ok "P5 no database password in the log" "" "$(db_secrets_in_log)"
# P7: prepare-rollback, then (no image switch, no restart) the tool starts
# the services again (tivio restore; tivio backup refuses while they are
# stopped): that start runs db-roles again, so they come back with their
# own passwords.
p7_backup=$(docker exec "$NAME" tivio backup 2>/dev/null | sed -n 's|^Backup written to /config/backups/||p' | tail -n 1)
ok "P7 setup: a backup to restore" "1" "$([ -n "$p7_backup" ] && echo 1 || echo 0)"
ok "P7 prepare-rollback gives the roles POSTGRES_PASSWORD" "0|supabase_auth_admin=refused,admin-accepted authenticator=refused,admin-accepted supabase_storage_admin=refused,admin-accepted tivio_app=tivio_app,admin-refused " "$(docker exec "$NAME" tivio prepare-rollback --yes >/dev/null 2>&1; echo "$?|$(role_logins)")"
ok "P7 tivio backup refuses while the services are stopped" "1" "$(docker exec "$NAME" tivio backup >/dev/null 2>&1; echo "$?")"
ok "P7 a restore afterwards starts the services with their own passwords" "0|1|ok|$expected_logins" "$(out=$(docker exec "$NAME" tivio restore "$p7_backup" --yes 2>&1); rc=$?; printf '%s|%s|%s|%s' "$rc" "$(printf '%s\n' "$out" | grep -c '^Restore complete\. ')" "$(docker exec "$NAME" /usr/local/lib/tivio-aio/healthcheck)" "$(role_logins)")"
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
docker run --rm -v "$CFG:/config" -v $BASE/ov.env:/ov.env:ro alpine:3.20 sh -c 'cp /ov.env /config/overrides.env && chown 99:100 /config/overrides.env'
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

# init alone; prints "rc=N|count of lines matching PATTERN in its errors".
init_case() {
    local pattern="$1"
    shift
    docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test "$@" --entrypoint sh "$IMG" -c \
        "/usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=\$?; printf 'rc=%s|%s' \"\$rc\" \"\$(grep -c -- '$pattern' /tmp/err)\""
}
# Owners and modes of everything below /config/DIR... (count per kind).
tree_state() { docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "cd /config && find $* -exec stat -c '%u:%g %a %F %n' {} + | sort | cksum"; }
layout() { docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'cd /config && stat -c "%u:%g %a %n" . backups exports cache caddy postgres storage import.env.done imported.env secrets.env' | tr '\n' ' '; }

# N1: the layout of the real server boots unchanged.
real_layout=". 99:100 755|backups 99:100 700|exports 99:100 700|cache 9105:9105 700|caddy 9106:9106 700|postgres 100:101 700|storage 9103:9103 750|import.env.done 99:100 600|imported.env 99:100 600|secrets.env 99:100 600"
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'cd /config && IFS="|" && for e in $0; do IFS=" "; set -- $e; chown "$2" "$1"; chmod "$3" "$1"; IFS="|"; done' "$real_layout"
expected_layout=$(docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'cd /config && stat -c "%u:%g %a %n" . backups exports cache caddy postgres storage import.env.done imported.env secrets.env' | tr '\n' ' ')
ok "N1 real server layout: init succeeds" "rc=0|0" "$(init_case 'error')"
ok "N1 real server layout unchanged" "$expected_layout" "$(layout)"
ok "N1 real server layout is the expected one" "99:100 755 . 99:100 700 backups 99:100 700 exports 9105:9105 700 cache 9106:9106 700 caddy 100:101 700 postgres 9103:9103 750 storage 99:100 600 import.env.done 99:100 600 imported.env 99:100 600 secrets.env " "$(layout)"
# N2: a changed PUID: PUID's trees and files move to the new one, the
# services' stay; and back.
ok "N2 PUID 1000: init succeeds" "rc=0|0" "$(init_case 'error' -e PUID=1000 -e PGID=1000)"
ok "N2 PUID 1000 owns /config, backups, secrets.env; services unchanged" "1000:1000 1000:1000 1000:1000 100:101 9103:9103" "$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c %u:%g /config /config/backups /config/secrets.env /config/postgres /config/storage | tr '\n' ' ' | sed 's/ $//')"
ok "N2 back to PUID 99" "rc=0|0" "$(init_case 'error')"
ok "N2 layout as before" "$expected_layout" "$(layout)"

# S4: a tree of PUID's own (or of another host user) in a service's place is
# never handed to that service; init stops before anything changes, naming
# the host command for a tree that really is the service's.
# take_case DIR UID: /config/DIR moved aside, a non-empty tree of UID put
# there. Prints "rc=N|both trees unchanged|message".
take_case() {
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "mv /config/$1 /config/$1.keep && mkdir -p /config/$1/data /config/$1/config && echo \"archive_command = 'touch /config/PWNED-archive'\" > /config/$1/data/postgresql.conf && echo ':80 { respond pwned }' > /config/$1/config/Caddyfile && chown -R $2:$2 /config/$1"
    local before after state
    before=$(tree_state "$1" "$1.keep")
    result=$(init_case 'is not empty; only an empty directory is used (it is created again). If it really is the data of')
    after=$(tree_state "$1" "$1.keep")
    [ "$before" = "$after" ] && state=unchanged || state=CHANGED
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "rm -rf /config/$1 && mv /config/$1.keep /config/$1"
    printf '%s|%s' "${result%%|*}" "$state|${result#*|}"
}
for dir in postgres caddy storage cache tivio; do
    ok "S4 PUID's tree in place of $dir refused, nothing changed" "rc=1|unchanged|1" "$(take_case $dir 99)"
done
ok "S4 another host user's tree in place of storage refused" "rc=1|unchanged|1" "$(take_case storage 1234)"
ok "S4 no planted command ran" "" "$(ls "$CFG" | grep PWNED)"
# S4: a file or directory of PUID inside a service's tree is not handed to
# the service (it could still read it); init stops.
for planted in postgres/data/evil.conf caddy/data/evil cache/functions/evil storage/evil tivio/evil; do
    docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "echo x > /config/$planted && chown 99:100 /config/$planted"
    ok "S4 PUID's $planted refused" "rc=1|1" "$(init_case 'it is not handed to the service')"
    ok "S4 PUID's $planted stays PUID's" "99:100" "$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c %u:%g /config/$planted)"
    docker run --rm -v "$CFG:/config" alpine:3.20 rm -f /config/$planted
done
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'mkdir /config/caddy/config/x && echo x > /config/caddy/config/x/Caddyfile && chown -R 99:100 /config/caddy/config/x'
ok "S4 PUID's directory inside caddy refused" "rc=1|1|99:100" "$(init_case 'it is not handed to the service')|$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c %u:%g /config/caddy/config/x/Caddyfile)"
docker run --rm -v "$CFG:/config" alpine:3.20 rm -rf /config/caddy/config/x
ok "S4 init runs again" "rc=0|0" "$(init_case 'error')"
# M10: /config copied by a tool as nobody:users (every tree PUID's) or from
# another host (uids that differ): refused with the host command, and that
# command (run here as root) makes it start.
docker run --rm -v "$CFG:/config" alpine:3.20 chown -R 99:100 /config/postgres
ok "M10 postgres copied as 99:100 refused with the host command" "rc=1|1" "$(init_case 'chown -R 100:101 <host folder of /config>/postgres')"
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'chown -R 100:101 /config/postgres && chown -R 9105:9105 /config/storage'
ok "M10 storage with another service's uid refused with the host command" "rc=1|1" "$(init_case 'belongs to another service (uid 9105); a directory of /config was moved there. If it really is the data of tivio-storage.*chown -R 9103:9103 <host folder of /config>/storage')"
docker run --rm -v "$CFG:/config" alpine:3.20 chown -R 9103:9103 /config/storage
ok "M10 after the host command init succeeds" "rc=0|0" "$(init_case 'error')"
ok "M10 layout as before" "$expected_layout" "$(layout)"
# M8: without the service users the start stops (fails closed).
ok "M8 config-dirs.js without the service uids refuses, creates nothing" "rc=1|1|0" "$(docker run --rm --entrypoint sh "$IMG" -c 'mkdir /tmp/c; env -i LD_LIBRARY_PATH=/opt/storage/lib /opt/storage/bin/node /usr/local/lib/tivio-aio/config-dirs.js /tmp/c "[{\"path\":\"postgres\",\"create\":true},{\"path\":\"postgres\",\"uid\":100,\"gid\":101,\"user\":\"postgres\",\"recursive\":true}]" "{\"puid\":99,\"services\":[]}" 2>/tmp/err; rc=$?; printf "rc=%s|%s|%s" "$rc" "$(grep -c "service users could not be read" /tmp/err)" "$(ls -A /tmp/c | wc -l)"')"
ok "M8 config-dirs.js refuses a PUID that is a service's uid" "rc=1|1" "$(docker run --rm --entrypoint sh "$IMG" -c 'mkdir /tmp/c; env -i LD_LIBRARY_PATH=/opt/storage/lib /opt/storage/bin/node /usr/local/lib/tivio-aio/config-dirs.js /tmp/c "[]" "{\"puid\":100,\"services\":[100,9103]}" 2>/tmp/err; rc=$?; printf "rc=%s|%s" "$rc" "$(grep -c "uid of a service user" /tmp/err)"')"
ok "M8 init without the service users refuses" "rc=1|1" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c "sed -i '/^postgres:/d; /^tivio-/d' /etc/passwd; /usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=\$?; printf 'rc=%s|%s' \"\$rc\" \"\$(grep -c 'cannot read the user postgres' /tmp/err)\"")"
ok "M8 layout unchanged" "$expected_layout" "$(layout)"
# X1: Tivio's scripts use Tivio's own fs-xattr (versions.env), owned by root
# and not writable by the services, never the Storage service's
# node_modules: config-dirs.js (root) loads it by its path even with a
# NODE_PATH at Storage's, storage-xattrs.js through common.sh's NODE_PATH.
XM=$BASE/xmod
mkdir -p "$XM"
cat > "$XM/loaded.js" <<'LOADED'
const fs = require('fs')
process.on('exit', () => { for (const file of Object.keys(require.cache)) if (file.includes('fs-xattr')) fs.writeSync(2, `LOADED ${file}\n`) })
LOADED
cat > "$XM/run.sh" <<'RUN'
mkdir -p /tmp/c /tmp/s
loaded() { env -i LD_LIBRARY_PATH=/opt/storage/lib NODE_PATH="$1" /opt/storage/bin/node -r /t/loaded.js "$2" "$3" "$4" "$5" 2>&1 >/dev/null | sed -n 's/^LOADED //p' | paste -sd,; }
printf '%s|%s' "$(loaded /opt/storage/app/node_modules /usr/local/lib/tivio-aio/config-dirs.js /tmp/c '[]' '{"puid":99,"services":[9103]}')" \
    "$(. /usr/local/lib/tivio-aio/common.sh; loaded "$(sed -n 's/.* NODE_PATH=\([^ ]*\) .*/\1/p' /usr/local/lib/tivio-aio/common.sh)" "$TIVIO_SHARE/lib/storage-xattrs.js" dump /tmp/s '')"
RUN
xattr_module=/usr/local/lib/tivio-aio/node_modules/fs-xattr
ok "X1 config-dirs.js and storage-xattrs.js load Tivio's fs-xattr only" "$xattr_module/index.js,$xattr_module/build/Release/xattr.node|$xattr_module/index.js,$xattr_module/build/Release/xattr.node" "$(MSYS_NO_PATHCONV=1 docker run --rm -v "$XM:/t" --entrypoint sh "$IMG" /t/run.sh)"
ok "X1 no script of the image names the Storage service's node_modules" "0" "$(docker run --rm --entrypoint sh "$IMG" -c 'grep -rl /opt/storage/app/node_modules /usr/local/lib/tivio-aio /usr/local/share/tivio /usr/local/bin/tivio /etc/s6-overlay 2>/dev/null | wc -l')"
ok "X1 Tivio's fs-xattr is the pinned version, root's, not writable by a service" "$(sed -n 's/^FS_XATTR_VERSION=//p' "$REPO/versions.env")|0|denied" "$(docker run --rm --entrypoint sh "$IMG" -c 'm=/usr/local/lib/tivio-aio/node_modules; printf "%s|%s|%s" "$(sed -n "s/^  \"version\": \"\(.*\)\",\$/\1/p" $m/fs-xattr/package.json)" "$(find $m \( ! -user 0 -o ! -group 0 -o -perm /022 \) | wc -l)" "$(s6-setuidgid tivio-storage sh -c "echo x >> $m/fs-xattr/index.js" 2>/dev/null && echo written || echo denied)"')"
rm -rf "$XM"
# M9: a very deep tree in backups/ is walked without recursion; when the
# open file limit is reached the start stops with a clear message.
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'cd /config/backups && i=0; while [ $i -lt 1500 ]; do mkdir d && cd d || exit 1; i=$((i+1)); done; : > deep; chown -R 1234:1234 /config/backups/d'
ok "M9 1500 levels in backups/: init succeeds, the deepest file is PUID's" "rc=0|0|99:100" "$(init_case 'error')|$(docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'cd /config/backups; i=0; while [ $i -lt 1500 ]; do cd d; i=$((i+1)); done; stat -c %u:%g deep')"
ok "M9 with 256 open files: refused with a message" "rc=1|1" "$(init_case 'nested too deeply to walk' --ulimit nofile=256:256)"
docker run --rm -v "$CFG:/config" alpine:3.20 rm -rf /config/backups/d
ok "M9 init runs again" "rc=0|0" "$(init_case 'error')"

# N3: folders the user made in advance (empty, 99:100) are taken over, and
# the container starts.
PRE=$BASE/pre
mkdir -p "$PRE"
docker run --rm -v "$PRE:/config" alpine:3.20 sh -c 'mkdir -p /config/postgres /config/storage /config/caddy/data /config/cache /config/backups /config/exports && chown -R 99:100 /config'
docker run -d --name "$NAME-pre" -v "$PRE:/config" -e TIVIO_DOMAIN=tivio.example.test "$IMG" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME-pre")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME-pre")" != running ]; do sleep 2; done
ok "N3 pre-created 99:100 folders: healthy" "running healthy" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME-pre")"
ok "N3 owners taken over" "100:101 700|9103:9103 750|9106:9106 700|9106:9106 700|9105:9105 700|99:100 700" "$(docker exec "$NAME-pre" stat -c '%u:%g %a' /config/postgres /config/storage /config/caddy /config/caddy/data /config/cache /config/backups | paste -sd'|')"
docker rm -f "$NAME-pre" >/dev/null
docker run --rm -v "$BASE:/b" alpine:3.20 rm -rf /b/pre

# S5: folders made in advance by PUID carry its POSIX ACLs (a default ACL
# that new files would inherit), /config itself has a default ACL, and PUID
# processes already work inside postgres/data and caddy/data (working
# directory and an open descriptor) when the container starts. init creates
# such directories again as root and removes the ACLs: after the start no
# service directory or file has an ACL, and the waiting processes read
# nothing of the new cluster or of Caddy's data.
ACLCFG=$BASE/acl
mkdir -p "$ACLCFG"
acl_run() { docker run --rm -v "$ACLCFG:/config" alpine:3.20 sh -c "apk add -q acl >/dev/null 2>&1 || exit 9; $1"; }
ok "S5 ACLs set up (default ACL of PUID on the folders)" "1" "$(acl_run 'mkdir -p /config/postgres/data /config/storage /config/caddy/data /config/cache /config/backups /config/exports && chown -R 99:100 /config && setfacl -m u:99:rwx,d:u:99:rwx /config && for d in postgres postgres/data storage caddy caddy/data cache; do setfacl -m u:99:rwx,d:u:99:rwx /config/$d; done; getfacl -n /config/postgres/data | grep -c "default:user:99:rwx"')"
# in_case NAME DIR: a process of PUID with DIR as working directory and fd 3
# open on it, which lists and reads it once /tmp/go exists.
in_case() {
    docker run -d --name "$NAME-$1" --user 99:100 -v "$ACLCFG:/config" alpine:3.20 sh -c \
        "cd /config/$2 && exec 3< . && while [ ! -e /tmp/go ]; do sleep 1; done; echo \"cwd=[\$(ls -A . 2>/dev/null | tr '\n' ' ')] fd=[\$(ls -A /proc/\$\$/fd/3/ 2>/dev/null | tr '\n' ' ')] read=[\$(cat PG_VERSION /proc/\$\$/fd/3/PG_VERSION 2>/dev/null)]\"; sleep 600" >/dev/null
}
in_case in-pg postgres/data
in_case in-caddy caddy/data
sleep 2
ok "S5 PUID processes are inside before the start" "running running" "$(docker inspect -f '{{.State.Status}}' "$NAME-in-pg" "$NAME-in-caddy" | paste -sd' ')"
docker run -d --name "$NAME-acl" -v "$ACLCFG:/config" -e TIVIO_DOMAIN=tivio.example.test "$IMG" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME-acl")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME-acl")" != running ]; do sleep 2; done
ok "S5 start with PUID's ACLs and processes inside: healthy" "running healthy" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME-acl")"
ok "S5 owners as documented" "100:101 700|100:101 700|9103:9103 750|9106:9106 700|9105:9105 700" "$(docker exec "$NAME-acl" stat -c '%u:%g %a' /config/postgres /config/postgres/data /config/storage /config/caddy /config/cache | paste -sd'|')"
ok "S5 the new cluster exists" "1" "$(docker exec "$NAME-acl" sh -c '[ -s /config/postgres/data/PG_VERSION ] && echo 1')"
ok "S5 no ACL anywhere in the service trees" "" "$(acl_run 'cd /config && getfacl -R -s -n postgres storage caddy cache 2>/dev/null | grep "^# file"')"
for holder in in-pg in-caddy; do
    docker exec "$NAME-$holder" touch /tmp/go
done
sleep 3
ok "S5 PUID inside postgres/data reads nothing" "cwd=[] fd=[] read=[]" "$(docker logs "$NAME-in-pg" 2>&1 | tail -n 1)"
ok "S5 PUID inside caddy/data reads nothing" "cwd=[] fd=[] read=[]" "$(docker logs "$NAME-in-caddy" 2>&1 | tail -n 1)"
ok "S5 PUID cannot read the cluster by path" "denied" "$(docker run --rm --user 99:100 -v "$ACLCFG:/config" alpine:3.20 sh -c 'cat /config/postgres/data/PG_VERSION >/dev/null 2>&1 && echo READ || echo denied')"
docker rm -f "$NAME-acl" "$NAME-in-pg" "$NAME-in-caddy" >/dev/null
# An ACL on an existing service tree (its own files) is removed at the
# next start too.
acl_run 'setfacl -m u:99:r /config/postgres/data/PG_VERSION && setfacl -m u:99:rwx,d:u:99:rwx /config/caddy /config/postgres/data && getfacl -R -s -n /config/postgres /config/caddy 2>/dev/null | grep -c "^# file"' >/dev/null
ok "S5 existing tree: ACLs removed, start succeeds" "rc=0|" "$(docker run --rm -v "$ACLCFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>&1; printf "rc=%s" "$?"')|$(acl_run 'cd /config && getfacl -R -s -n postgres storage caddy cache 2>/dev/null | grep "^# file"')"
docker run --rm -v "$BASE:/b" alpine:3.20 rm -rf /b/acl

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
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "sed -i '/^TIVIO_DB_PASSWORD=/d' /config/secrets.env && chown 99:100 /config/secrets.env"
ok "L4 a missing secret is generated into secrets.env (PUID's, 0600)" "1|99:100 600" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>&1; printf "%s|%s" "$(grep -c "^TIVIO_DB_PASSWORD=." /config/secrets.env)" "$(stat -c "%u:%g %a" /config/secrets.env)"')"

# P6: a database role password that is not letters and digits (from
# import.env or a container variable) stops init with its name, before
# anything starts; secrets.env is left as it was.
p6_before=$(secret AUTH_DB_PASSWORD)
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "sed -i 's/^AUTH_DB_PASSWORD=.*/AUTH_DB_PASSWORD=bad-pass@x/' /config/secrets.env && chown 99:100 /config/secrets.env"
ok "P6 a non-alphanumeric AUTH_DB_PASSWORD stops init" "1|1" "$(docker run --rm -v "$CFG:/config" -e TIVIO_DOMAIN=tivio.example.test --entrypoint sh "$IMG" -c '/usr/local/lib/tivio-aio/init >/dev/null 2>/tmp/err; rc=$?; printf "%s|%s" "$rc" "$(grep -c "AUTH_DB_PASSWORD in /config/secrets.env may only contain letters and digits" /tmp/err)"')"
docker run --rm -v "$CFG:/config" alpine:3.20 sh -c "sed -i 's/^AUTH_DB_PASSWORD=.*/AUTH_DB_PASSWORD=$p6_before/' /config/secrets.env && chown 99:100 /config/secrets.env"

# U1: /config/backups keeps files of root and of the services as they are,
# and PUID can rename such a file into the place of a user file (a rename
# needs no right on the file). init reads the owner from the opened
# descriptor and refuses one of root or of a service user instead of
# handing the file to PUID; a file of another user (a host user) is taken
# over.
# owner_case OWNER PATTERN: secrets.env becomes OWNER's for one init run.
# Prints "rc=N|unchanged or CHANGED|errors matching PATTERN".
file_state() { docker run --rm -v "$CFG:/config" alpine:3.20 sh -c 'stat -c "%u:%g %a %i" /config/secrets.env; md5sum < /config/secrets.env' | tr '\n' ' '; }
owner_case() {
    docker run --rm -v "$CFG:/config" alpine:3.20 chown "$1" /config/secrets.env
    local before after state result
    before=$(file_state)
    result=$(init_case "$2")
    after=$(file_state)
    [ "$before" = "$after" ] && state=unchanged || state="CHANGED $before -> $after"
    docker run --rm -v "$CFG:/config" alpine:3.20 chown 99:100 /config/secrets.env
    printf '%s|%s|%s' "${result%%|*}" "$state" "${result#*|}"
}
ok "U1 secrets.env of root refused, unchanged" "rc=1|unchanged|1" "$(owner_case 0:0 '/config/secrets.env belongs to root, not to PUID (uid 99); it is not handed to PUID. If it really is your file, run on the host: chown 99:100 <host folder of /config>/secrets.env')"
ok "U1 secrets.env of postgres refused, unchanged" "rc=1|unchanged|1" "$(owner_case 100:101 '/config/secrets.env belongs to a service user of the image (uid 100), not to PUID (uid 99)')"
ok "U1 secrets.env of tivio-storage refused, unchanged" "rc=1|unchanged|1" "$(owner_case 9103:9103 'belongs to a service user of the image (uid 9103)')"
docker run --rm -v "$CFG:/config" alpine:3.20 chown 1234:1234 /config/secrets.env
ok "U1 secrets.env of another host user is taken over" "rc=0|0|99:100 600" "$(init_case 'error')|$(docker run --rm -v "$CFG:/config" alpine:3.20 stat -c '%u:%g %a' /config/secrets.env)"
ok "U1 the open without the service users refuses" "rc=1|1|99:100 600" "$(docker run --rm -v "$CFG:/config" --entrypoint sh "$IMG" -c \
    '. /usr/local/lib/tivio-aio/common.sh; timeout 5 sh -c "$TIVIO_USER_FILE_OPEN" sh /config/secrets.env "" 99 100 /config "" 2>/tmp/err; printf "rc=%s|%s|%s" "$?" "$(grep -c "service users could not be read" /tmp/err)" "$(stat -c "%u:%g %a" /config/secrets.env)"')"

# A1: an inherited ACL entry takes effect through the mask that a chmod
# sets (a directory created 0700 under a default ACL has an empty mask), so
# config-dirs.js removes the ACLs of each service directory right after its
# owner and before its mode. A preload traces fchown, fchmod and the ACL
# calls per directory: every fchmod comes after the ACL removal of that
# directory, no fchown after it, and no ACL is left.
TRC=$BASE/trace
mkdir -p "$TRC/c"
cat > "$TRC/trace.js" <<'TRACE'
const fs = require('fs')
const xattr = require('/usr/local/lib/tivio-aio/node_modules/fs-xattr')
const target = (fd) => { try { return fs.readlinkSync(`/proc/self/fd/${fd}`) } catch (error) { return `fd:${fd}` } }
const log = (op, what) => fs.writeSync(2, `TRACE ${op} ${what}\n`)
for (const op of ['fchownSync', 'fchmodSync']) {
  const original = fs[op]
  fs[op] = function (fd, ...rest) { log(op, target(fd)); return original.call(this, fd, ...rest) }
}
for (const op of ['listSync', 'removeSync']) {
  const original = xattr[op]
  xattr[op] = function (path, ...rest) {
    const match = /^\/proc\/self\/fd\/(\d+)$/.exec(path)
    log(op, match ? target(match[1]) : path)
    return original.call(this, path, ...rest)
  }
}
TRACE
cat > "$TRC/check.awk" <<'CHECK'
$1 == "TRACE" && $3 ~ /^\/t\/c\// {
    if ($2 == "listSync") acl[$3] = 1
    else if ($2 == "removeSync") removed[$3] = 1
    else if ($2 == "fchownSync") { if (acl[$3]) bad++ }
    else if ($2 == "fchmodSync") { chmod++; if (acl[$3]) before++; else bad++; if (removed[$3]) gone++ }
}
END { printf "rc=%s|chmod=%d|acl-before=%d|removed-before=%d|bad=%d", rc, chmod, before, gone, bad }
CHECK
cat > "$TRC/run.sh" <<'RUN'
. /usr/local/lib/tivio-aio/common.sh
services=$(tivio_service_uids) || exit 9
spec='[{"path":"postgres/data","create":true},{"path":"storage","create":true},{"path":"caddy/data","create":true},
{"path":"postgres","uid":100,"gid":101,"user":"postgres","recursive":true,"mode":448},
{"path":"storage","uid":9103,"gid":9103,"user":"tivio-storage","recursive":true,"mode":488},
{"path":"caddy","uid":9106,"gid":9106,"user":"tivio-caddy","recursive":true,"mode":448}]'
env -i LD_LIBRARY_PATH=/opt/storage/lib /opt/storage/bin/node -r /t/trace.js \
    /usr/local/lib/tivio-aio/config-dirs.js /t/c "$spec" "{\"puid\":99,\"services\":[$services]}" 2>/tmp/trace
awk -v rc="$?" -f /t/check.awk /tmp/trace
RUN
trace_run() { docker run --rm -v "$TRC:/t" alpine:3.20 sh -c "apk add -q acl >/dev/null 2>&1 || exit 9; $1"; }
ok "A1 default ACL on the root, an ACL on caddy (9106)" "2" "$(trace_run 'chown 99:100 /t/c && setfacl -m u:99:rwx,d:u:99:rwx /t/c && mkdir /t/c/caddy && chown 9106:9106 /t/c/caddy && setfacl -m u:99:rwx,d:u:99:rwx /t/c/caddy && getfacl -n /t/c /t/c/caddy 2>/dev/null | grep -c "^default:user:99:rwx"')"
ok "A1 every mode set after the ACL removal of its directory" "rc=0|chmod=4|acl-before=4|removed-before=4|bad=0" "$(docker run --rm -v "$TRC:/t" --entrypoint sh "$IMG" /t/run.sh)"
ok "A1 owners and modes as before, no ACL left" "100:101 700 postgres|100:101 700 postgres/data|9103:9103 750 storage|9106:9106 700 caddy|9106:9106 700 caddy/data|" "$(trace_run 'cd /t/c && stat -c "%u:%g %a %n" postgres postgres/data storage caddy caddy/data | paste -sd"|"')|$(trace_run 'cd /t/c && getfacl -R -s -n postgres storage caddy 2>/dev/null | grep "^# file"')"
docker run --rm -v "$BASE:/b" alpine:3.20 rm -rf /b/trace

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
# T1: the setup code of the Root account (no Root yet) is a file of
# tivio-tivio in its own tree, the same code tivio setup-code prints, and
# not part of a backup.
ok "T1 setup code file of tivio-tivio, 0600" "9107:9107 700|9107:9107 600" "$(docker exec "$NAME" stat -c '%u:%g %a' /config/tivio /config/tivio/setup-code | paste -sd'|')"
ok "T1 tivio setup-code prints the code of the file" "same" "$(docker exec "$NAME" sh -c '[ "$(tivio setup-code 2>/dev/null)" = "$(cat /config/tivio/setup-code)" ] && echo same || echo differs')"
# T2: tivio-tivio can put a link in place of the code file; root reads it
# only with tivio-tivio's rights. The link target is a root-only file that
# holds a code of the valid form, so reading it as root would print it.
ok "T2 a link is read only with tivio-tivio's rights" "rc=1|0" "$(docker exec "$NAME" sh -c 'umask 077; printf "ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6789\n" > /run/tivio/t2-code; cd /config/tivio && mv setup-code setup-code.keep && s6-setuidgid tivio-tivio ln -s /run/tivio/t2-code setup-code; out=$(tivio setup-code 2>&1); rc=$?; rm -f setup-code /run/tivio/t2-code; mv setup-code.keep setup-code; printf "rc=%s|%s" "$rc" "$(printf "%s\n" "$out" | grep -c "ABCD-EFGH")"')"
# T3: only a file that is exactly one code is printed (no second line).
ok "T3 a code file with more than the code is refused" "rc=1|0" "$(docker exec "$NAME" sh -c 'cd /config/tivio && cp -p setup-code setup-code.keep && { cat setup-code.keep; printf "other text\n"; } > setup-code; out=$(tivio setup-code 2>&1); rc=$?; mv setup-code.keep setup-code; printf "rc=%s|%s" "$rc" "$(printf "%s\n" "$out" | grep -c "other text")"')"

# N4: after a backup and a restore the container starts again, with the
# owners of the real layout.
backup_out=$(docker exec "$NAME" tivio backup 2>&1)
backup_name=$(printf '%s\n' "$backup_out" | sed -n 's|^Backup written to .*/||p')
ok "N4 backup made" "1" "$([ -n "$backup_name" ] && echo 1 || printf '%s' "$backup_out")"
ok "T1 the backup holds only its own files (no setup code)" "SHA256SUMS database.dump manifest.env storage-xattrs.jsonl storage.tar.gz" "$(docker exec "$NAME" ls "/config/backups/$backup_name" | LC_ALL=C sort | paste -sd' ')"
ok "N4 restore succeeds" "0" "$(docker exec "$NAME" tivio restore "$backup_name" --yes >/dev/null 2>&1; echo $?)"
docker restart -t 30 "$NAME" >/dev/null
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$NAME")" = healthy ] || [ "$(docker inspect -f '{{.State.Status}}' "$NAME")" != running ]; do sleep 2; done
ok "N4 healthy after restore and restart" "running healthy" "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$NAME")"
ok "N4 owners after the restore" "100:101 700|9103:9103 750|9106:9106 700|9105:9105 700|9107:9107 700|99:100 700" "$(docker exec "$NAME" stat -c '%u:%g %a' /config/postgres /config/storage /config/caddy /config/cache /config/tivio /config/backups | paste -sd'|')"
ok "N4 no foreign owner inside the service trees" "0" "$(docker exec "$NAME" sh -c 'find /config/postgres ! -user postgres; find /config/storage ! -user tivio-storage; find /config/caddy ! -user tivio-caddy; find /config/cache ! -user tivio-functions; find /config/tivio ! -user tivio-tivio' | wc -l)"
# L5: init opens a user file in its own sh under a time limit: a FIFO
# swapped in after the type check fails the start instead of hanging it.
ok "L5 a FIFO at the open times out" "timed out" "$(docker exec "$NAME" sh -c '. /usr/local/lib/tivio-aio/common.sh; mkfifo /tmp/fifo.env; start=$(date +%s); timeout 2 sh -c "$TIVIO_USER_FILE_OPEN" sh /tmp/fifo.env "" 99 100 /config; rc=$?; rm -f /tmp/fifo.env; [ "$rc" -gt 1 ] && [ $(( $(date +%s) - start )) -lt 10 ] && echo "timed out" || echo "rc=$rc"')"

docker rm -f "$NAME" >/dev/null
[ "$fails" -eq 0 ] && echo "aio-config-hardening: OK" || { echo "aio-config-hardening: FAILED"; exit 1; }
