#!/bin/sh

set -eu
# Run from the repository root against an All-in-One container: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"

command -v jq >/dev/null 2>&1 || { echo "jq is required" >&2; exit 1; }

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

public_url=$(env_value SUPABASE_PUBLIC_URL)
# The All-in-One serves Tivio (add-on) at the backend's address.
addon_origin=${public_url%/}
request_url=${DISCOVERY_TEST_URL:-${public_url%/}/.well-known/tivio}
expected_key=$(env_value ANON_KEY)
configured_publishable_key=$(env_value SUPABASE_PUBLISHABLE_KEY 2>/dev/null || true)
configured_secret_key=$(env_value SUPABASE_SECRET_KEY 2>/dev/null || true)
response=$(mktemp)
headers=$(mktemp)

cleanup() {
    rm -f "$response" "$headers"
}
trap cleanup EXIT

if [ -n "$configured_publishable_key" ] && [ -n "$configured_secret_key" ]; then
    expected_key=$configured_publishable_key
fi

curl --fail-with-body -sS \
    -D "$headers" \
    -H "Origin: https://app.example.invalid" \
    "$request_url" \
    > "$response"

jq -e \
    --arg backend_url "$public_url"     --arg addon_origin "$addon_origin" \
    --arg publishable_key "$expected_key" \
    '
        type == "object"
        and (keys | sort) == [
            "addon_origin",
            "backend_url",
            "capabilities",
            "publishable_key",
            "self_hosted",
            "service",
            "version"
        ]
        and .version == 1
        and .service == "tivio"
        and .self_hosted == true
        and .backend_url == $backend_url
        and .addon_origin == $addon_origin
        and .publishable_key == $publishable_key
        and .capabilities == {
            "email_password_auth": true,
            "tv_login": true
        }
    ' "$response" >/dev/null

tr -d '\r' < "$headers" | grep -Fqi 'content-type: application/json; charset=utf-8'
tr -d '\r' < "$headers" | grep -Fqi 'access-control-allow-origin: *'

post_status=$(curl -sS -o /dev/null -w '%{http_code}' \
    -X POST \
    "$request_url")
[ "${post_status#2}" = "$post_status" ] || {
    echo "Discovery endpoint accepted POST with HTTP $post_status" >&2
    exit 1
}

# Only GET and OPTIONS reach the discovery route; HEAD does not.
head_status=$(curl -sS -o /dev/null -w '%{http_code}' --head "$request_url")
[ "$head_status" = 401 ] || {
    echo "Discovery endpoint answered HEAD with HTTP $head_status, expected 401" >&2
    exit 1
}

# A plain OPTIONS request (no preflight) gets the document as well.
curl --fail-with-body -sS -X OPTIONS "$request_url" > "$response"
jq -e '.service == "tivio" and .version == 1' "$response" >/dev/null

# CORS preflight: answered by the gateway with an empty body.
preflight_status=$(curl -sS -o "$response" -D "$headers" -w '%{http_code}' \
    -X OPTIONS \
    -H "Origin: https://app.example.invalid" \
    -H "Access-Control-Request-Method: GET" \
    -H "Access-Control-Request-Headers: x-client-info" \
    "$request_url")
[ "$preflight_status" = 200 ] || {
    echo "Discovery preflight returned HTTP $preflight_status" >&2
    exit 1
}
[ ! -s "$response" ] || {
    echo "Discovery preflight returned a body" >&2
    exit 1
}
tr -d '\r' < "$headers" | grep -Fqi 'access-control-allow-origin: *'
tr -d '\r' < "$headers" | grep -Fqi 'access-control-allow-methods: GET,HEAD,PUT,PATCH,POST,DELETE,OPTIONS,TRACE,CONNECT'
tr -d '\r' < "$headers" | grep -Fqi 'access-control-allow-headers: x-client-info'

# The old Nuvio address is gone (clear cut, no transition): the public URL
# answers it with 404, the gateway sends no discovery document.
old_status=$(curl -sS -o "$response" -w '%{http_code}' "${public_url%/}/.well-known/nuvio")
[ "$old_status" = 404 ] || {
    echo "Old discovery address /.well-known/nuvio returned HTTP $old_status, expected 404" >&2
    exit 1
}
if grep -Fq '"publishable_key"' "$response"; then
    echo "Old discovery address /.well-known/nuvio returned a discovery document" >&2
    exit 1
fi

echo "OK  unauthenticated backend discovery contract"
