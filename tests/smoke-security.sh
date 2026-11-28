#!/bin/sh

set -eu
# Run from the repository root: image pins from versions.env, settings from .env.
: "${COMPOSE_ENV_FILES:=versions.env,.env}"
export COMPOSE_ENV_FILES
# Compose or All-in-One: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"

command -v jq >/dev/null 2>&1 || { echo "jq is required" >&2; exit 1; }

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

query() {
    tivio_exec db psql -U supabase_admin -d postgres -Atc "$1"
}

request_rpc() {
    token=$1
    function_name=$2
    body=$3
    curl -sS -o "$response" -w '%{http_code}' \
        -X POST \
        -H "apikey: $anon_key" \
        -H "Authorization: Bearer $token" \
        -H "Content-Type: application/json" \
        --data "$body" \
        "$public_url/rest/v1/rpc/$function_name"
}

assert_allowed() {
    status=$(request_rpc "$1" "$2" "$3")
    case "$status" in
        200|204) ;;
        *)
            echo "$2 should be callable, got HTTP $status: $(cat "$response")" >&2
            exit 1
            ;;
    esac
}

assert_denied() {
    status=$(request_rpc "$1" "$2" "$3")
    case "$status" in
        401|403|404) ;;
        *)
            echo "$2 should be private, got HTTP $status: $(cat "$response")" >&2
            exit 1
            ;;
    esac
}

email="security-smoke-$(date -u +%s)@example.invalid"
password="Security-$(openssl rand -hex 12)"
public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
service_key=$(env_value SERVICE_ROLE_KEY)
# The API gateway itself. In local mode (CI) that is the public URL; behind a
# domain, unknown paths belong to Tivio, so point this at the gateway port.
gateway_url=${GATEWAY_TEST_URL:-$public_url}
response=$(mktemp)
headers=$(mktemp)
user_id=""

cleanup() {
    rm -f "$response" "$headers"
    if [ -n "$user_id" ]; then
        query "delete from auth.users where id = '$user_id'" >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT

signup=$(curl --fail-with-body -sS \
    -X POST \
    -H "apikey: $anon_key" \
    -H "Authorization: Bearer $anon_key" \
    -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/signup")

access_token=$(printf '%s' "$signup" | jq -er '.access_token')
user_id=$(printf '%s' "$signup" | jq -er '.user.id')

assert_allowed "$anon_key" health_ping '{}'
assert_allowed "$anon_key" get_avatar_catalog '{}'
assert_denied "$anon_key" cleanup_anonymous_users '{}'
assert_denied "$anon_key" sync_patch_profile '{"p_profile_id":1}'
assert_denied "$anon_key" sync_export_account_backup '{}'
assert_denied "$anon_key" sync_pull_media_servers '{"p_profile_id":1}'
assert_denied "$anon_key" approve_device_login_session '{"p_user_code":"ABC234"}'

assert_allowed "$access_token" sync_pull_profiles '{}'
assert_denied "$access_token" cleanup_anonymous_users '{}'
assert_denied "$access_token" consume_tv_login_session \
    '{"p_code":"not-a-code","p_device_nonce":"not-a-nonce"}'
assert_denied "$access_token" emit_sync_invalidation \
    "{\"p_user_id\":\"$user_id\",\"p_profile_id\":1,\"p_surface\":\"forbidden\",\"p_metadata\":{}}"
assert_denied "$access_token" tivio_default_catalog_url '{}'
assert_denied "$access_token" sync_normalize_media_server '{"p_server":{}}'
assert_denied "$access_token" normalize_tv_subtitle_colors '{"p_settings":{}}'

echo "OK  public RPC allowlist and private helpers"

# API gateway rules (formerly Kong, volumes/api/kong.yml): apikey check per
# route group, Authorization rewrite, CORS and the gateway's own answers.

fail() {
    echo "$*" >&2
    if [ -s "$response" ]; then
        cat "$response" >&2
        echo >&2
    fi
    exit 1
}

# gw METHOD PATH [CURL_ARGS...]: one request; status in $gw_status, response
# headers in $headers, body in $response.
gw() {
    gw_method=$1
    gw_path=$2
    shift 2
    gw_label="$gw_method $gw_path"
    gw_status=$(curl -sS -o "$response" -D "$headers" -w '%{http_code}' \
        -X "$gw_method" "$@" "$gateway_url$gw_path")
}

header_value() {
    tr -d '\r' < "$headers" | awk -v name="$1" '
        {
            i = index($0, ":")
            if (i > 0 && tolower(substr($0, 1, i - 1)) == tolower(name)) {
                value = substr($0, i + 1)
                sub(/^[ \t]+/, "", value)
                sub(/[ \t]+$/, "", value)
                print value
            }
        }'
}

expect_status() {
    [ "$gw_status" = "$1" ] || fail "$gw_label: expected HTTP $1, got $gw_status"
}

expect_header() {
    actual=$(header_value "$1")
    [ "$actual" = "$2" ] || fail "$gw_label: expected '$1: $2', got '$actual'"
}

expect_no_header() {
    tr -d '\r' < "$headers" | grep -iq "^$1:" && fail "$gw_label: unexpected header $1"
    return 0
}

expect_json() {
    jq -e "$1" "$response" >/dev/null 2>&1 || fail "$gw_label: response does not match $1"
}

# The gateway's own 401 for the apikey check.
expect_key_error() {
    expect_status 401
    expect_header WWW-Authenticate Key
    expect_header Content-Type 'application/json; charset=utf-8'
    expect_header Access-Control-Allow-Origin '*'
    expect_json ".message == \"$1\" and (.request_id | test(\"^[0-9a-f]{32}$\")) and (keys == [\"message\", \"request_id\"])"
}

# Every apikey-protected route group refuses missing, empty, unknown and
# duplicate keys, also when only a Bearer token is sent.
for route in \
    "GET /auth/v1/health" \
    "POST /rest/v1/rpc/health_ping" \
    "POST /graphql/v1" \
    "GET /realtime/v1/websocket" \
    "GET /realtime/v1/api/ping"
do
    method=${route% *}
    path=${route#* }
    gw "$method" "$path"
    expect_key_error "No API key found in request"
    gw "$method" "$path" -H "Origin: https://app.example.invalid"
    expect_key_error "No API key found in request"
    gw "$method" "$path" -H "apikey;"
    expect_key_error "No API key found in request"
    gw "$method" "$path" -H "Authorization: Bearer $anon_key"
    expect_key_error "No API key found in request"
    gw "$method" "$path" -H "apikey: not-a-key"
    expect_key_error "Unauthorized"
    gw "$method" "$path?apikey=not-a-key"
    expect_key_error "Unauthorized"
    gw "$method" "$path" -H "apikey: $anon_key" -H "apikey: $anon_key"
    expect_key_error "Duplicate API key found"
    gw "$method" "$path?apikey=$anon_key&apikey=$anon_key"
    expect_key_error "Duplicate API key found"
    # An empty apikey header wins over the query parameter.
    gw "$method" "$path?apikey=$anon_key" -H "apikey;"
    expect_key_error "No API key found in request"
    # OPTIONS without Origin is no preflight and needs a key as well.
    gw OPTIONS "$path" -H "Access-Control-Request-Method: GET"
    expect_key_error "No API key found in request"
done

# Valid keys: header or query parameter, anon or service_role.
gw GET /auth/v1/health -H "apikey: $anon_key"
expect_status 200
expect_json '.name == "GoTrue"'
gw GET /auth/v1/health -H "apikey: $service_key"
expect_status 200
gw GET "/auth/v1/health?apikey=$anon_key"
expect_status 200
gw POST /rest/v1/rpc/health_ping -H "apikey: $anon_key" \
    -H "Content-Type: application/json" --data '{}'
expect_status 200
# GraphQL gets Content-Profile graphql_public added.
gw POST /graphql/v1 -H "apikey: $anon_key" \
    -H "Content-Type: application/json" --data '{"query":"{__typename}"}'
expect_status 200
expect_json '.data.__typename == "Query"'
expect_header Content-Profile graphql_public
# Realtime is not part of the stack: behind a valid key it answers 503.
for path in /realtime/v1/websocket /realtime/v1/api/ping; do
    gw GET "$path" -H "apikey: $anon_key"
    expect_status 503
    expect_header Access-Control-Allow-Origin '*'
    expect_json '.message == "name resolution failed" and (.request_id | test("^[0-9a-f]{32}$"))'
done
# The Realtime admin API stays blocked, without CORS, even for a preflight.
for path in /realtime/v1/api/tenants /realtime/v1/api/openapi; do
    gw GET "$path" -H "apikey: $service_key" -H "Origin: https://app.example.invalid"
    expect_status 403
    expect_header Content-Type 'application/json; charset=utf-8'
    expect_no_header Access-Control-Allow-Origin
    expect_json '. == {"message":"Access is forbidden."}'
    gw OPTIONS "$path" -H "Origin: https://app.example.invalid" \
        -H "Access-Control-Request-Method: GET"
    expect_status 403
done

# Authorization rewrite: without an Authorization header, or with an opaque
# "Bearer sb_" one, the apikey value is passed on as Authorization (without
# "Bearer", so GoTrue's admin API refuses it); a user's Bearer token stays.
gw GET "/auth/v1/admin/users?per_page=1" -H "apikey: $service_key" \
    -H "Authorization: Bearer $service_key"
expect_status 200
gw GET "/auth/v1/admin/users?per_page=1" -H "apikey: $service_key"
expect_status 401
expect_json '.error_code == "no_authorization"'
gw GET "/auth/v1/admin/users?per_page=1" -H "apikey: $service_key" \
    -H "Authorization: Bearer sb_secret_not_a_key"
expect_status 401
expect_json '.error_code == "no_authorization"'
gw GET /auth/v1/user -H "apikey: $anon_key" -H "Authorization: Bearer $access_token"
expect_status 200
expect_json ".id == \"$user_id\""

# Open routes need no apikey.
gw GET /auth/v1/.well-known/jwks.json
expect_status 200
expect_header Access-Control-Allow-Origin '*'
expect_json 'has("keys")'
gw GET /auth/v1/verify
expect_status 400
expect_json '.error_code == "validation_failed"'
gw GET "/auth/v1/authorize?provider=github"
expect_status 400
expect_json '.error_code == "validation_failed"'
gw GET /auth/v1/callback
expect_status 303
gw GET /sso/saml/metadata
expect_status 404
expect_json '.error_code == "saml_provider_disabled"'
gw GET /.well-known/oauth-authorization-server
expect_status 404
expect_json '.error_code == "feature_disabled"'

# Storage has no apikey check; the apikey stands in for a missing
# Authorization header, and an empty Authorization header is removed rather
# than passed on (Storage then reports it as missing).
gw GET /storage/v1/status
expect_status 200
expect_header Access-Control-Allow-Origin '*'
gw GET /storage/v1/bucket
expect_status 400
expect_json ".message == \"headers must have required property 'authorization'\""
gw GET /storage/v1/bucket -H "apikey: $service_key"
expect_status 200
expect_json 'any(.[]; .id == "avatars")'
gw GET /storage/v1/bucket -H "apikey: $service_key" -H "Authorization: Bearer sb_secret_not_a_key"
expect_status 200
expect_json 'any(.[]; .id == "avatars")'
gw GET /storage/v1/bucket -H "apikey: $service_key" -H "Authorization;"
expect_status 400
expect_json ".message == \"headers must have required property 'authorization'\""
gw GET /storage/v1/bucket -H "Authorization;"
expect_status 400
expect_json ".message == \"headers must have required property 'authorization'\""

# Edge Functions have no apikey check.
gw GET /functions/v1/health-check
expect_status 200
expect_header Access-Control-Allow-Origin '*'
expect_json '.status == "healthy"'

# CORS: the gateway answers preflights itself (no apikey needed) and sets
# Access-Control-Allow-Origin: * on every response, also over the upstream's.
for path in \
    /auth/v1/health /auth/v1/verify /rest/v1/rpc/health_ping /graphql/v1 \
    /realtime/v1/websocket /storage/v1/bucket /functions/v1/health-check \
    /.well-known/nuvio /.well-known/oauth-authorization-server
do
    gw OPTIONS "$path" -H "Origin: https://app.example.invalid" \
        -H "Access-Control-Request-Method: POST" \
        -H "Access-Control-Request-Headers: apikey, authorization, content-type"
    expect_status 200
    expect_header Access-Control-Allow-Origin '*'
    expect_header Access-Control-Allow-Methods 'GET,HEAD,PUT,PATCH,POST,DELETE,OPTIONS,TRACE,CONNECT'
    expect_header Access-Control-Allow-Headers 'apikey, authorization, content-type'
    [ ! -s "$response" ] || fail "$gw_label: preflight has a body"
    gw OPTIONS "$path" -H "Origin: https://app.example.invalid" \
        -H "Access-Control-Request-Method: GET"
    expect_status 200
    expect_no_header Access-Control-Allow-Headers
done
gw GET /auth/v1/health -H "apikey: $anon_key" -H "Origin: https://app.example.invalid"
expect_status 200
expect_header Access-Control-Allow-Origin '*'

# Any other path was Kong's Studio route behind basic auth.
for path in /does-not-exist /auth/v1 /rest/v1 /AUTH/V1/health; do
    gw GET "$path" -H "apikey: $anon_key"
    expect_status 401
    expect_header WWW-Authenticate 'Basic realm="service"'
    expect_header Access-Control-Allow-Origin '*'
    expect_json '.message == "Unauthorized" and (.request_id | test("^[0-9a-f]{32}$"))'
done

echo "OK  API gateway apikey, Authorization and CORS rules"
