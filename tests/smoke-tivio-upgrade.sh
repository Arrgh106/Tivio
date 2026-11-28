#!/bin/sh
# ############################################################################
# NEVER RUN THIS ON A PRODUCTION HOST.
#
# It starts a complete throwaway stack and finally deletes its containers AND
# VOLUMES (docker compose down -v). It runs under its own Compose project
# (tivio-upgrade-<pid>) and refuses to start while any container, volume or
# network of the projects "nuvio" or "tivio" (the names real deployments use)
# exists on this Docker host, but run it only on a development or CI machine.
# ############################################################################
#
# Upgrade test: an installation from before Tivio (launcher ./nuvio, NUVIO_*
# settings, the Nuvio account dashboard, external-proxy mode) is updated in
# place to a Tivio version. Afterwards the same volumes and data are in use,
# the proxy network is still the old one (with both gateway aliases) and
# ./nuvio still works (as a forwarder to ./tivio).
#
#   tests/smoke-tivio-upgrade.sh OLD_REF NEW_REF [PROXY_PORT]
#
# Works in a throwaway clone of this repository (removed at the end, with its
# containers and volumes). The exported COMPOSE_PROJECT_NAME takes precedence
# over the project name in compose.yml. The old version names its volumes
# after the Compose project (here tivio-upgrade-<pid>_*); on a real host that
# project is "nuvio", which is what TIVIO_VOLUME_PREFIX=nuvio keeps. The test
# sets TIVIO_VOLUME_PREFIX to its own project name to stand in for that. Set TIVIO_IMAGE (for
# example tivio:dev from `docker build`) to test an image that is not
# published yet; exported COMPOSE_FILE / COMPOSE_PATH_SEPARATOR are passed
# through (e.g. for an extra override on Docker Desktop).

set -eu

# Prints what exists of Compose project $1 on this host (empty: nothing).
project_resources() {
    docker ps -aq --filter "label=com.docker.compose.project=$1"
    docker volume ls -q --filter "label=com.docker.compose.project=$1"
    docker network ls -q --filter "label=com.docker.compose.project=$1"
}

# A real deployment runs as project "nuvio" (before Tivio) or "tivio": refuse
# to work next to either.
for real_project in nuvio tivio; do
    if [ -n "$(project_resources "$real_project")" ]; then
        echo "REFUSED: this Docker host has containers, volumes or networks of the Compose project \"$real_project\"." >&2
        echo "         This test must never run next to a real deployment." >&2
        exit 3
    fi
done

[ $# -ge 2 ] || { echo "usage: $0 OLD_REF NEW_REF [PROXY_PORT]" >&2; exit 2; }
project="tivio-upgrade-$$"
[ -z "$(project_resources "$project")" ] || { echo "REFUSED: project $project exists" >&2; exit 3; }
COMPOSE_PROJECT_NAME=$project
export COMPOSE_PROJECT_NAME
old_ref=$1
new_ref=$2
proxy_port=${3:-8088}
domain=upgrade.example.invalid

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
# External-proxy mode creates this network; remove it again only if we did.
# The upgrade must keep the old network nuvio-proxy and not create tivio-proxy.
proxy_network_existed=0
new_proxy_network_existed=0
docker network inspect nuvio-proxy >/dev/null 2>&1 && proxy_network_existed=1
docker network inspect tivio-proxy >/dev/null 2>&1 && new_proxy_network_existed=1
clone="$work/repo"

fail() {
    echo "FAIL $*" >&2
    exit 1
}

cleanup() {
    status=$?
    if [ -f "$clone/.env" ]; then
        (cd "$clone" && docker compose -p "$project" down -v --remove-orphans >/dev/null 2>&1) || true
    fi
    if [ "$proxy_network_existed" -eq 0 ]; then
        docker network rm nuvio-proxy >/dev/null 2>&1 || true
    fi
    if [ "$new_proxy_network_existed" -eq 0 ]; then
        docker network rm tivio-proxy >/dev/null 2>&1 || true
    fi
    rm -rf "$work"
    exit "$status"
}
trap cleanup EXIT

git clone -q -c core.autocrlf=false "$ROOT" "$clone"
cd "$clone"
git checkout -q "$old_ref"
sh ./nuvio setup --domain "$domain" --proxy external --proxy-port "$proxy_port" --no-import-account >/dev/null
[ "$(docker compose config | sed -n "s/^name: //p")" = "$project" ] \
    || fail "Compose project name is not $project"
sh ./nuvio up >"$work/up-old.log" 2>&1 || { tail -30 "$work/up-old.log" >&2; fail "old version did not start"; }
docker compose ps --format '{{.Service}}' | grep -qx account-dashboard || fail "old version runs no account-dashboard"
echo "OK  old version ($old_ref) running with account-dashboard"

# Data that must survive: a row in the database and a file in Storage.
db_name=$(sed -n 's/^POSTGRES_DB=//p' .env | head -n 1)
[ -n "$db_name" ] || fail "POSTGRES_DB missing in .env"
db_query() { docker compose exec -T db psql -U supabase_admin -d "$db_name" -Atc "$1"; }
db_query "create table public.upgrade_marker (v text); insert into public.upgrade_marker values ('before-upgrade')" >/dev/null
docker compose run --rm --no-deps --entrypoint sh storage     -c "printf 'upgrade fixture' > /var/lib/storage/upgrade-sentinel" >/dev/null
old_volumes=$(docker volume ls -q --filter "label=com.docker.compose.project=$project" | sort)
[ -n "$old_volumes" ] || fail "old version created no volumes"
[ "$(sed -n 's/^NUVIO_PROXY_MODE=//p' .env)" = "external" ] || fail "old .env has no NUVIO_PROXY_MODE=external"

git checkout -q "$new_ref"
# Stand-in for the real prefix "nuvio" (see the header); migrate_env keeps it.
printf 'TIVIO_VOLUME_PREFIX=%s
' "$project" >> .env
# The old command, as an existing user still types it: it forwards to ./tivio.
sh ./nuvio up >"$work/up-new.log" 2>&1 || { tail -40 "$work/up-new.log" >&2; fail "upgrade ./nuvio up failed"; }
grep -q './nuvio is deprecated, use ./tivio' "$work/up-new.log" || fail "./nuvio printed no deprecation hint"
echo "OK  ./nuvio up after checkout of $new_ref (forwarded, with hint)"

if grep -q '^NUVIO_' .env; then fail "NUVIO_ settings left in .env"; fi
grep -qx 'TIVIO_PROXY_MODE=external' .env || fail "TIVIO_PROXY_MODE=external missing in .env"
grep -qx 'TIVIO_PROXY_NETWORK=nuvio-proxy' .env || fail "TIVIO_PROXY_NETWORK=nuvio-proxy missing in .env"
set -- .env.bak-*
[ -e "$1" ] || fail "no .env.bak-* backup of the old settings"
grep -q '^NUVIO_PROXY_MODE=external$' "$1" || fail "backup lacks the old NUVIO_ settings"
echo "OK  .env migrated to TIVIO_* (old settings backed up)"

new_volumes=$(docker volume ls -q --filter "label=com.docker.compose.project=$project" | sort)
missing_volumes=$(printf '%s
' "$old_volumes" | grep -vxF "$new_volumes" || true)
[ -z "$missing_volumes" ] || fail "volumes of the old version are no longer in use: $missing_volumes"
[ "$(db_query "select v from public.upgrade_marker")" = "before-upgrade" ] || fail "database row did not survive the upgrade"
[ "$(docker compose run --rm --no-deps --entrypoint cat storage /var/lib/storage/upgrade-sentinel)" = "upgrade fixture" ]     || fail "Storage file did not survive the upgrade"
echo "OK  same volumes, database row and Storage file survived"

docker network inspect nuvio-proxy >/dev/null 2>&1 || fail "proxy network nuvio-proxy is gone"
if [ "$new_proxy_network_existed" -eq 0 ] && docker network inspect tivio-proxy >/dev/null 2>&1; then
    fail "upgrade created the network tivio-proxy"
fi
aliases=$(docker inspect --format '{{range $name, $net := .NetworkSettings.Networks}}{{$name}}: {{range $net.Aliases}}{{.}} {{end}}{{println}}{{end}}' "$(docker compose ps -q caddy)")
printf '%s
' "$aliases" | grep -q '^nuvio-proxy: .*tivio-gateway' || fail "caddy lacks the alias tivio-gateway on nuvio-proxy: $aliases"
printf '%s
' "$aliases" | grep -q '^nuvio-proxy: .*nuvio-gateway' || fail "caddy lacks the alias nuvio-gateway on nuvio-proxy: $aliases"
echo "OK  proxy network stays nuvio-proxy, aliases tivio-gateway and nuvio-gateway"

status_output=$(sh ./nuvio status 2>"$work/status.err") || fail "./nuvio status failed after the upgrade"
printf '%s
' "$status_output" | grep -q 'tivio' || fail "./nuvio status shows no tivio service"
grep -q 'deprecated' "$work/status.err" || fail "./nuvio status printed no deprecation hint"
sh ./tivio status >/dev/null || fail "./tivio status failed after the upgrade"
echo "OK  ./nuvio and ./tivio both work after the upgrade"

[ "$(docker inspect --format '{{.State.Health.Status}}' "$(docker compose ps -q tivio)")" = "healthy" ] \
    || fail "tivio is not healthy"
echo "OK  tivio healthy"

if docker ps -a --format '{{.Names}}' | grep -q "^$project-account-dashboard-"; then
    fail "account-dashboard container still exists"
fi
echo "OK  account-dashboard container removed"

grep -qx 'TIVIO_PROXY_HOPS=2' .env || fail "TIVIO_PROXY_HOPS=2 missing in .env"
grep -Eq '^TIVIO_SECRET_KEY=[0-9a-f]{64}$' .env || fail "TIVIO_SECRET_KEY not generated"
grep -Eq '^TIVIO_DB_PASSWORD=[0-9a-f]{48}$' .env || fail "TIVIO_DB_PASSWORD not generated"
echo "OK  .env has TIVIO_PROXY_HOPS=2 and generated Tivio secrets"

gateway="http://127.0.0.1:$proxy_port"
status=$(curl -sS -o "$work/login.html" -w '%{http_code}' -H "Host: $domain" "$gateway/manage/anmelden")
[ "$status" = "200" ] || fail "/manage/anmelden through Caddy answered HTTP $status"
grep -q 'name="password"' "$work/login.html" || fail "/manage/anmelden through Caddy is not Tivio's login"
echo "OK  /manage/anmelden through Caddy: 200"

status=$(curl -sS -o /dev/null -D "$work/root.headers" -w '%{http_code}' -H "Host: $domain" "$gateway/")
[ "$status" = "303" ] || fail "/ through Caddy answered HTTP $status instead of 303"
tr -d '\r' < "$work/root.headers" | grep -Eqi '^location: (https?://[^/]+)?/manage$' || fail "/ does not redirect to /manage"
echo "OK  / through Caddy: 303 to /manage"

status=$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $domain" "$gateway/account/login")
[ "$status" = "404" ] || fail "old dashboard path /account/login answered HTTP $status instead of 404"
echo "OK  old dashboard route gone (/account/login: 404)"

echo "Tivio upgrade test passed."
