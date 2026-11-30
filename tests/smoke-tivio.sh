#!/bin/sh
# Smoke test for the tivio service in the All-in-One container (tests/smoke-aio.sh):
# the Root account (setup mode of a new container, the code of
# tivio setup-code the same as in the log, setup over HTTP, sign-in with the
# username, an account created by Root, no administration for accounts,
# tivio root-password), add-on manifest, root redirect, doctor line and
# backup contents.

set -eu
# Run from the repository root against an All-in-One container: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"
. "$(dirname "$0")/lib/root-setup.sh"

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

fail() {
    echo "FAIL $*" >&2
    exit 1
}

tivio_sql() {
    tivio_exec db psql -U supabase_admin -d postgres -Atc "$1"
}

# The public URL (TIVIO_TEST_URL overrides it); the container runs in proxy
# mode bundled or external, never without one.
case "$(env_value TIVIO_PROXY_MODE 2>/dev/null || true)" in
    bundled|external) tivio_url=$(env_value SUPABASE_PUBLIC_URL) ;;
    *) tivio_url="" ;;
esac
tivio_url=${TIVIO_TEST_URL:-${tivio_url%/}}
[ -n "$tivio_url" ] || fail "no proxy mode in $TIVIO_ENV_FILE; set TIVIO_TEST_URL"
response=$(mktemp)
headers=$(mktemp)
trap 'rm -f "$response" "$headers"' EXIT

# A new container: no Root account yet, every page leads to the setup page.
status=$(curl -sS -o "$response" -w '%{http_code}' "$tivio_url/manage/einrichtung")
[ "$status" = "200" ] || fail "/manage/einrichtung answered HTTP $status"
grep -q 'name="code"' "$response" || fail "/manage/einrichtung shows no setup form"
[ "$(tivio_redirect "$tivio_url/manage")" = "303 /manage/einrichtung" ] || fail "/manage does not lead to the setup page"
echo "OK  Tivio setup page (no Root account yet)"

stamp=$(date -u +%s)
root_name=root
root_password="Root-$(openssl rand -hex 16)"
root_cookie=$(tivio_root_setup "$tivio_url" "$TIVIO_AIO_CONTAINER" "$root_name" "$root_password") ||
    fail "Root setup over HTTP"
tivio_signed_in "$tivio_url" "$root_cookie" || fail "the Root session of the setup does not work"
[ "$(tivio_redirect "$tivio_url/manage" "$root_cookie")" = "303 /manage/verwaltung" ] ||
    fail "/manage does not take Root to the administration"
echo "OK  Root set up over HTTP with the code of tivio setup-code (the same as in the log)"

status=$(curl -sS -o /dev/null -w '%{http_code}' "$tivio_url/manage/einrichtung")
[ "$status" = "404" ] || fail "/manage/einrichtung answered HTTP $status after the setup"
docker exec "$TIVIO_AIO_CONTAINER" test ! -e /config/tivio/setup-code || fail "the setup code file is still there"
tivio_cli setup-code | grep -q 'already set up' || fail "tivio setup-code does not say Root is set up"
status=$(curl -sS -o "$response" -w '%{http_code}' "$tivio_url/manage/anmelden")
[ "$status" = "200" ] || fail "/manage/anmelden answered HTTP $status"
grep -q 'name="password"' "$response" || fail "/manage/anmelden shows no login form"
echo "OK  setup page gone, code file removed, Tivio login page"

root_cookie=$(tivio_sign_in "$tivio_url" "$root_name" "$root_password") || fail "Root sign-in with the username"
tivio_signed_in "$tivio_url" "$root_cookie" || fail "the Root session does not work"
echo "OK  Root signs in with its username"

# Root creates an account (GoTrue, with an invitation link).
csrf=$(curl -sS -H "Cookie: $root_cookie" "$tivio_url/manage/verwaltung/konten" |
    sed -n 's/.*name="csrf" value="\([^"]*\)".*/\1/p' | head -n 1)
[ -n "$csrf" ] || fail "no CSRF token on the accounts page of Root"
created_email="smoke-root-$stamp@example.invalid"
status=$(curl -sS -o "$response" -w '%{http_code}' -X POST -H "Cookie: $root_cookie" \
    --data-urlencode "csrf=$csrf" --data-urlencode "email=$created_email" --data-urlencode "display_name=Smoke Konto" \
    "$tivio_url/manage/verwaltung/konten")
[ "$status" = "200" ] || fail "Root creating an account answered HTTP $status"
[ "$(tivio_sql "select count(*) from tivio.accounts_meta m join auth.users u on u.id = m.user_id where u.email = '$created_email'")" = 1 ] ||
    fail "the account Root created is missing"
echo "OK  Root creates an account"

# An account has no administration (sign-up is on in tests/smoke-aio.sh).
user_email="smoke-user-$stamp@example.invalid"
user_password="User-$(openssl rand -hex 12)"
anon_key=$(env_value ANON_KEY)
status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
    -H "apikey: $anon_key" -H "Authorization: Bearer $anon_key" -H "Content-Type: application/json" \
    --data "{\"email\":\"$user_email\",\"password\":\"$user_password\"}" \
    "$(env_value SUPABASE_PUBLIC_URL)/auth/v1/signup")
case "$status" in
    200|201) ;;
    *) fail "signup of the account: HTTP $status" ;;
esac
user_cookie=$(tivio_sign_in "$tivio_url" "$user_email" "$user_password") || fail "sign-in of the account"
tivio_signed_in "$tivio_url" "$user_cookie" || fail "the account's session does not work"
for path in /manage/verwaltung /manage/verwaltung/konten /manage/verwaltung/quellen; do
    status=$(curl -sS -o /dev/null -w '%{http_code}' -H "Cookie: $user_cookie" "$tivio_url$path")
    [ "$status" = "404" ] || fail "an account gets HTTP $status on $path"
done
status=$(curl -sS -o "$response" -w '%{http_code}' -H "Cookie: $user_cookie" "$tivio_url/manage")
[ "$status" = "200" ] || fail "an account's overview answered HTTP $status"
grep -q 'href="/manage/verwaltung' "$response" && fail "an account's pages link to the administration"
echo "OK  accounts have no administration"

# tivio root-password: a password from stdin, and --generate; each signs Root
# out everywhere.
new_root_password="Root-$(openssl rand -hex 16)"
printf '%s\n' "$new_root_password" | tivio_cli root-password >/dev/null 2>&1 || fail "tivio root-password from stdin"
tivio_signed_in "$tivio_url" "$root_cookie" && fail "the Root session survives tivio root-password"
tivio_sign_in "$tivio_url" "$root_name" "$root_password" >/dev/null 2>&1 && fail "the old Root password still works"
root_cookie=$(tivio_sign_in "$tivio_url" "$root_name" "$new_root_password") || fail "Root sign-in with the new password"
generated=$(tivio_cli root-password --generate 2>/dev/null) || fail "tivio root-password --generate"
[ "${#generated}" -ge 12 ] || fail "tivio root-password --generate printed no password"
tivio_signed_in "$tivio_url" "$root_cookie" && fail "the Root session survives tivio root-password --generate"
tivio_sign_in "$tivio_url" "$root_name" "$generated" >/dev/null || fail "Root sign-in with the generated password"
for secret in "$root_password" "$new_root_password" "$generated"; do
    docker logs "$TIVIO_AIO_CONTAINER" 2>&1 | grep -qF "$secret" && fail "a Root password is in the log"
done
echo "OK  tivio root-password (stdin, --generate) signs Root out; no password in the log"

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
printf '%s\n' "$doctor_output" | grep -qx 'OK  Tivio' || fail "tivio doctor does not report Tivio: $doctor_output"
printf '%s\n' "$doctor_output" | grep -qi 'dashboard' && fail "tivio doctor still checks the account dashboard"
echo "OK  Doctor reports Tivio"

backup_output=$(tivio_cli backup)
backup_dir=$(printf '%s\n' "$backup_output" | sed -n 's/^Backup written to //p' | tail -n 1)
backup_host_dir=$(tivio_host_path "$backup_dir")
[ -f "$backup_host_dir/database.dump" ] || fail "backup wrote no database dump"
toc=$(tivio_exec db pg_restore -l < "$backup_host_dir/database.dump")
for table in sources source_accesses profile_sources profile_addon_keys accounts_meta audit_log; do
    printf '%s\n' "$toc" | grep -Eq "TABLE DATA tivio $table " || fail "backup lacks tivio.$table"
done
echo "OK  Backup contains schema tivio"
printf '%s\n' "$toc" | grep -Eq "TABLE DATA tivio_private root_account " || fail "backup lacks tivio_private.root_account"
printf '%s\n' "$toc" | grep -Eq "TABLE DATA tivio_private root_sessions " && fail "backup holds the Root sessions"
echo "OK  Backup keeps the Root account, not its sessions"

echo "Tivio smoke test passed."
