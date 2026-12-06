#!/bin/sh

set -eu
# Run from the repository root against an All-in-One container: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

query() {
    tivio_exec db psql -U supabase_admin -d postgres -Atc "$1"
}

email="selfhost-smoke-$(date -u +%s)@example.invalid"
password="Smoke-$(openssl rand -hex 12)"
public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
response=$(mktemp)
user_id=""

cleanup() {
    if [ -n "$user_id" ]; then
        query "delete from auth.users where id = '$user_id'" >/dev/null
    fi
    rm -f "$response"
}
trap cleanup EXIT

status=$(curl -sS -o "$response" -w '%{http_code}' \
    -X POST \
    -H "apikey: $anon_key" \
    -H "Authorization: Bearer $anon_key" \
    -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/signup")

case "$status" in
    200|201) ;;
    *)
        echo "Signup failed with HTTP $status" >&2
        sed -n '1,20p' "$response" >&2
        exit 1
        ;;
esac

user_id=$(query "select id from auth.users where email = '$email'")
[ -n "$user_id" ] || { echo "Signup did not create an auth user" >&2; exit 1; }

# No default add-ons (migration 37): a new account gets none but Tivio's own
# row, which Tivio adds to profiles, not to a bare sign-up.
addon_count=$(query "select count(*) from public.addons where user_id = '$user_id' and managed_by is distinct from 'tivio'")
[ "$addon_count" = "0" ] || { echo "Expected no default add-ons, got $addon_count" >&2; exit 1; }

echo "OK  signup without default add-ons"
