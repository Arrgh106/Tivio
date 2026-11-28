#!/bin/sh
# Smoke test for the tivio service in a running stack (after ./tivio up):
# login page, add-on manifest, root redirect, doctor line and backup contents.

set -eu
# Run from the repository root: image pins from versions.env, settings from .env.
: "${COMPOSE_ENV_FILES:=versions.env,.env}"
export COMPOSE_ENV_FILES
# Compose or All-in-One: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

fail() {
    echo "FAIL $*" >&2
    exit 1
}

# Same address ./tivio doctor uses: the gateway with a domain, else the
# loopback port of compose.local.yml.
case "$(env_value TIVIO_PROXY_MODE 2>/dev/null || true)" in
    bundled|external) tivio_url=$(env_value SUPABASE_PUBLIC_URL) ;;
    *)
        tivio_port=$(env_value TIVIO_PORT 2>/dev/null || true)
        [ -n "$tivio_port" ] || tivio_port=$(env_value ACCOUNT_DASHBOARD_PORT 2>/dev/null || true)
        tivio_url="http://localhost:${tivio_port:-3000}"
        ;;
esac
tivio_url=${TIVIO_TEST_URL:-${tivio_url%/}}
response=$(mktemp)
headers=$(mktemp)
trap 'rm -f "$response" "$headers"' EXIT

status=$(curl -sS -o "$response" -w '%{http_code}' "$tivio_url/manage/anmelden")
[ "$status" = "200" ] || fail "/manage/anmelden answered HTTP $status"
grep -q 'name="password"' "$response" || fail "/manage/anmelden shows no login form"
echo "OK  Tivio login page"

status=$(curl -sS -o "$response" -w '%{http_code}' "$tivio_url/addon/x/manifest.json")
[ "$status" = "200" ] || fail "add-on manifest answered HTTP $status"
grep -Fq '"name":"Tivio"' "$response" || fail "add-on manifest is not Tivio's: $(cat "$response")"
echo "OK  Tivio add-on manifest"

status=$(curl -sS -o /dev/null -D "$headers" -w '%{http_code}' "$tivio_url/")
case "$status" in
    301|302|303|307|308) ;;
    *) fail "/ answered HTTP $status instead of a redirect" ;;
esac
tr -d '\r' < "$headers" | grep -Eqi '^location: (https?://[^/]+)?/manage$' \
    || fail "/ does not redirect to /manage"
echo "OK  Root redirects to /manage"

status=$(curl -sS -o /dev/null -w '%{http_code}' "$tivio_url/manage/healthz")
[ "$status" = "200" ] || fail "/manage/healthz answered HTTP $status"
echo "OK  Tivio health endpoint"

doctor_output=$(tivio_cli doctor)
printf '%s\n' "$doctor_output" | grep -qx 'OK  Tivio' || fail "./tivio doctor does not report Tivio: $doctor_output"
printf '%s\n' "$doctor_output" | grep -qi 'dashboard' && fail "./tivio doctor still checks the account dashboard"
echo "OK  Doctor reports Tivio"

backup_output=$(tivio_cli backup)
backup_dir=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
backup_host_dir=$(tivio_host_path "$backup_dir")
[ -f "$backup_host_dir/database.dump" ] || fail "backup wrote no database dump"
toc=$(tivio_exec db pg_restore -l < "$backup_host_dir/database.dump")
for table in sources source_accesses profile_sources profile_addon_keys instance_admins accounts_meta audit_log; do
    printf '%s\n' "$toc" | grep -Eq "TABLE DATA tivio $table " || fail "backup lacks tivio.$table"
done
echo "OK  Backup contains schema tivio"

echo "Tivio smoke test passed."
