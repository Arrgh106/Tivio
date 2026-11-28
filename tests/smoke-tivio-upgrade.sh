#!/bin/sh
# ############################################################################
# NEVER RUN THIS ON A PRODUCTION HOST.
#
# It starts a complete throwaway stack and finally deletes its containers AND
# VOLUMES (docker compose down -v). It runs under its own Compose project
# (nuvio-upgrade-<pid>) and refuses to start while any container, volume or
# network of the project "nuvio" exists on this Docker host, but run it only
# on a development or CI machine.
# ############################################################################
#
# Upgrade test: an installation from before Tivio (with the Nuvio account
# dashboard, external-proxy mode) is updated in place to a Tivio version.
#
#   tests/smoke-tivio-upgrade.sh OLD_REF NEW_REF [PROXY_PORT]
#
# Works in a throwaway clone of this repository (removed at the end, with its
# containers and volumes). compose.yml names the project "nuvio"; the exported
# COMPOSE_PROJECT_NAME takes precedence over that. Set TIVIO_IMAGE (for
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

# A real deployment runs as project "nuvio": refuse to work next to it.
if [ -n "$(project_resources nuvio)" ]; then
    echo "REFUSED: this Docker host has containers, volumes or networks of the Compose project \"nuvio\"." >&2
    echo "         This test must never run next to a real deployment." >&2
    exit 3
fi

[ $# -ge 2 ] || { echo "usage: $0 OLD_REF NEW_REF [PROXY_PORT]" >&2; exit 2; }
project="nuvio-upgrade-$$"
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
proxy_network_existed=0
docker network inspect nuvio-proxy >/dev/null 2>&1 && proxy_network_existed=1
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

git checkout -q "$new_ref"
sh ./nuvio up >"$work/up-new.log" 2>&1 || { tail -40 "$work/up-new.log" >&2; fail "upgrade ./nuvio up failed"; }
echo "OK  ./nuvio up after checkout of $new_ref"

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
