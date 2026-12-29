#!/bin/sh
# Unit tests for the settings init derives from the proxy mode and the
# public address (tivio_derive_public_settings, tivio_derived_settings,
# tivio_proxy_hops, tivio_public_url_settings in aio/lib/instance.sh;
# normalize_domain, validate_proxy_mode, validate_http_url in aio/lib/env.sh):
# the derived values per mode, the refusals, and that the derived keys are
# exactly the ones init treats as derived. TIVIO_PROXY_HOPS decides which
# X-Forwarded-For entry is the client IP for the login rate limits. Takes
# over the asserts of the former CI step "Verify domain conversion preserves
# existing configuration" (./tivio set-domain). No containers.
set -eu

REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
INIT="$REPO/aio/rootfs/usr/local/lib/tivio-aio/init"

failures=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*" >&2; failures=$((failures + 1)); }
die() {
    echo "Error: $*" >&2
    exit 1
}
. "$REPO/aio/lib/env.sh"
. "$REPO/aio/lib/instance.sh"

# derived MODE DOMAIN PUBLIC_URL: the derived settings plus the Caddy address,
# sorted.
derived() {
    derived_output=$(
        tivio_derive_public_settings "$1" "$2" "$3"
        tivio_derived_settings
        printf 'CADDY_ADDRESS=%s\n' "$TIVIO_DERIVED_CADDY_ADDRESS"
    ) || return 1
    printf '%s\n' "$derived_output" | LC_ALL=C sort
}

# expect_derived NAME MODE DOMAIN PUBLIC_URL EXPECTED_LINES
expect_derived() {
    expect_name=$1
    expected=$(printf '%s\n' "$5" | sed '/^$/d' | LC_ALL=C sort)
    if ! actual=$(derived "$2" "$3" "$4" 2>&1); then
        fail "$expect_name: refused: $actual"
    elif [ "$actual" = "$expected" ]; then
        pass "$expect_name"
    else
        fail "$expect_name: expected [$expected] got [$actual]"
    fi
}

# expect_refused NAME PATTERN MODE DOMAIN PUBLIC_URL
expect_refused() {
    if output=$(derived "$3" "$4" "$5" 2>&1); then
        fail "$1: accepted: $output"
    elif printf '%s' "$output" | grep -Fq -- "$2"; then
        pass "$1"
    else
        fail "$1: unexpected message: $output"
    fi
}

# Bundled (the former set-domain backend.example.com): one proxy (Caddy).
expect_derived "bundled with a domain" bundled backend.example.com "" "
TIVIO_PROXY_MODE=bundled
TIVIO_PROXY_HOPS=1
TIVIO_DOMAIN=backend.example.com
SUPABASE_PUBLIC_URL=https://backend.example.com
API_EXTERNAL_URL=https://backend.example.com
SITE_URL=https://backend.example.com
ADDITIONAL_REDIRECT_URLS=https://backend.example.com
MAILER_EXTERNAL_HOSTS=backend.example.com
WEBAUTHN_RP_ID=backend.example.com
WEBAUTHN_RP_ORIGINS=https://backend.example.com
CADDY_ADDRESS=backend.example.com
"
# External (the former set-domain proxy.example.com --proxy external): the
# reverse proxy plus Caddy.
expect_derived "external with a domain" external proxy.example.com "" "
TIVIO_PROXY_MODE=external
TIVIO_PROXY_HOPS=2
TIVIO_DOMAIN=proxy.example.com
SUPABASE_PUBLIC_URL=https://proxy.example.com
API_EXTERNAL_URL=https://proxy.example.com
SITE_URL=https://proxy.example.com
ADDITIONAL_REDIRECT_URLS=https://proxy.example.com
MAILER_EXTERNAL_HOSTS=proxy.example.com
WEBAUTHN_RP_ID=proxy.example.com
WEBAUTHN_RP_ORIGINS=https://proxy.example.com
CADDY_ADDRESS=:80
"
expect_derived "no mode means external" "" proxy.example.com "" "
TIVIO_PROXY_MODE=external
TIVIO_PROXY_HOPS=2
TIVIO_DOMAIN=proxy.example.com
SUPABASE_PUBLIC_URL=https://proxy.example.com
API_EXTERNAL_URL=https://proxy.example.com
SITE_URL=https://proxy.example.com
ADDITIONAL_REDIRECT_URLS=https://proxy.example.com
MAILER_EXTERNAL_HOSTS=proxy.example.com
WEBAUTHN_RP_ID=proxy.example.com
WEBAUTHN_RP_ORIGINS=https://proxy.example.com
CADDY_ADDRESS=:80
"
# External with a public URL with a port (no domain; trailing slash dropped).
expect_derived "external with TIVIO_PUBLIC_URL and port" external "" "http://192.168.1.10:8088/" "
TIVIO_PROXY_MODE=external
TIVIO_PROXY_HOPS=2
TIVIO_DOMAIN=192.168.1.10
SUPABASE_PUBLIC_URL=http://192.168.1.10:8088
API_EXTERNAL_URL=http://192.168.1.10:8088
SITE_URL=http://192.168.1.10:8088
ADDITIONAL_REDIRECT_URLS=http://192.168.1.10:8088
MAILER_EXTERNAL_HOSTS=192.168.1.10:8088
WEBAUTHN_RP_ID=192.168.1.10
WEBAUTHN_RP_ORIGINS=http://192.168.1.10:8088
CADDY_ADDRESS=:80
"
# A public URL beats the domain for the URLs; the domain stays.
expect_derived "external with domain and TIVIO_PUBLIC_URL" external tivio.example.com "https://tv.example.com:8443" "
TIVIO_PROXY_MODE=external
TIVIO_PROXY_HOPS=2
TIVIO_DOMAIN=tivio.example.com
SUPABASE_PUBLIC_URL=https://tv.example.com:8443
API_EXTERNAL_URL=https://tv.example.com:8443
SITE_URL=https://tv.example.com:8443
ADDITIONAL_REDIRECT_URLS=https://tv.example.com:8443
MAILER_EXTERNAL_HOSTS=tv.example.com:8443
WEBAUTHN_RP_ID=tv.example.com
WEBAUTHN_RP_ORIGINS=https://tv.example.com:8443
CADDY_ADDRESS=:80
"
expect_derived "bundled accepts its own public URL" bundled backend.example.com "https://backend.example.com/" "
TIVIO_PROXY_MODE=bundled
TIVIO_PROXY_HOPS=1
TIVIO_DOMAIN=backend.example.com
SUPABASE_PUBLIC_URL=https://backend.example.com
API_EXTERNAL_URL=https://backend.example.com
SITE_URL=https://backend.example.com
ADDITIONAL_REDIRECT_URLS=https://backend.example.com
MAILER_EXTERNAL_HOSTS=backend.example.com
WEBAUTHN_RP_ID=backend.example.com
WEBAUTHN_RP_ORIGINS=https://backend.example.com
CADDY_ADDRESS=backend.example.com
"

[ "$(tivio_proxy_hops external)" = 2 ] && [ "$(tivio_proxy_hops bundled)" = 1 ] &&
    pass "proxy hops: external 2, bundled 1" || fail "proxy hops"

# normalize_domain: scheme and trailing slash dropped; anything else refused.
for case_line in \
    "backend.example.com backend.example.com" \
    "https://backend.example.com backend.example.com" \
    "http://backend.example.com/ backend.example.com" \
    "backend.example.com/ backend.example.com" \
    "Tivio-1.example.com Tivio-1.example.com"; do
    set -- $case_line
    if result=$(normalize_domain "$1" 2>&1) && [ "$result" = "$2" ]; then
        pass "normalize_domain $1"
    else
        fail "normalize_domain $1: $result"
    fi
done
for bad_domain in "backend.example.com:8443" "https://backend.example.com/path" ".example.com" "example.com." \
    "-example.com" "example.com-" "exa mple.com" "exa_mple.com" "https://" "a/b"; do
    if result=$( (normalize_domain "$bad_domain") 2>&1); then
        fail "normalize_domain refuses [$bad_domain]: got $result"
    elif printf '%s' "$result" | grep -q "domain must be a valid hostname"; then
        pass "normalize_domain refuses [$bad_domain]"
    else
        fail "normalize_domain [$bad_domain]: unexpected message: $result"
    fi
done
expect_derived "the domain is normalized" bundled "https://backend.example.com/" "" "
TIVIO_PROXY_MODE=bundled
TIVIO_PROXY_HOPS=1
TIVIO_DOMAIN=backend.example.com
SUPABASE_PUBLIC_URL=https://backend.example.com
API_EXTERNAL_URL=https://backend.example.com
SITE_URL=https://backend.example.com
ADDITIONAL_REDIRECT_URLS=https://backend.example.com
MAILER_EXTERNAL_HOSTS=backend.example.com
WEBAUTHN_RP_ID=backend.example.com
WEBAUTHN_RP_ORIGINS=https://backend.example.com
CADDY_ADDRESS=backend.example.com
"

# Refusals.
expect_refused "unknown proxy mode" "proxy mode must be bundled or external" local backend.example.com ""
expect_refused "bundled without a domain" "TIVIO_PROXY_MODE=bundled needs TIVIO_DOMAIN" bundled "" ""
expect_refused "bundled with another public URL" "with TIVIO_PROXY_MODE=bundled the public URL is https://backend.example.com" bundled backend.example.com "https://other.example.com"
expect_refused "external without domain and URL" "set TIVIO_DOMAIN (host name of the reverse proxy) or TIVIO_PUBLIC_URL" external "" ""
expect_refused "public URL with a path" "TIVIO_PUBLIC_URL must be scheme://host[:port] without a path" external "" "https://tv.example.com/tivio"
expect_refused "public URL without scheme" "TIVIO_PUBLIC_URL must be an http:// or https:// URL" external "" "tv.example.com"
expect_refused "public URL with a space" "TIVIO_PUBLIC_URL must be an http:// or https:// URL without spaces" external "" "https://tv example.com"
expect_refused "invalid domain" "domain must be a valid hostname" external "backend.example.com:8443" ""

# The derived keys are exactly the ones init does not take over from an
# import.env (is_derived_key) plus TIVIO_DOMAIN, so no other setting is ever
# replaced by the derivation and no derived one sticks from an old
# installation.
derived_keys=$(derived external proxy.example.com "" | cut -d= -f1 | grep -vx 'CADDY_ADDRESS\|TIVIO_DOMAIN' | LC_ALL=C sort | tr '\n' ' ')
init_keys=$(sed -n '/^is_derived_key() {$/,/^}$/p' "$INIT" | sed -n 's/^[[:space:]]*\([A-Z_|]*\)) return 0 ;;$/\1/p' | tr '|' '\n' | LC_ALL=C sort | tr '\n' ' ')
if [ -n "$init_keys" ] && [ "$derived_keys" = "$init_keys" ]; then
    pass "derived keys match is_derived_key of init"
else
    fail "derived keys [$derived_keys] differ from is_derived_key of init [$init_keys]"
fi
# init uses these functions for the derivation (not a copy of its own).
grep -q '^tivio_derive_public_settings "$(user_value TIVIO_PROXY_MODE)" "$(user_value TIVIO_DOMAIN)" "$(user_value TIVIO_PUBLIC_URL)"$' "$INIT" &&
    grep -q '^tivio_derived_settings > "$work/derived"$' "$INIT" &&
    pass "init derives through tivio_derive_public_settings" || fail "init does not call tivio_derive_public_settings / tivio_derived_settings"

# RUST_LOG (tivio_check_log_setting, aio/lib/env.sh): the effective value
# stays when it has only the characters of a log filter, else it is dropped
# from the merged settings with a warning (never printing the value).
LOG_WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-settings.XXXXXX")
trap 'rm -rf "$LOG_WORK"' EXIT

# log_setting VALUE...: the RUST_LOG lines left after the check (one input
# line per VALUE, later ones win); the warnings in $LOG_WORK/warnings.
log_setting() {
    {
        echo "TIVIO_TIMEZONE=Europe/Berlin"
        printf 'RUST_LOG=%s\n' "$@"
    } > "$LOG_WORK/all"
    tivio_check_log_setting "$LOG_WORK/all" 2> "$LOG_WORK/warnings" || return 1
    grep -qx 'TIVIO_TIMEZONE=Europe/Berlin' "$LOG_WORK/all" || return 1
    grep '^RUST_LOG=' "$LOG_WORK/all" | tail -n 1
}

for good in "info" "tivio=debug" "warn,tivio::addon=trace,sqlx=warn" "tower_http.x=debug,h2-x=off"; do
    if result=$(log_setting "$good") && [ "$result" = "RUST_LOG=$good" ] && [ ! -s "$LOG_WORK/warnings" ]; then
        pass "RUST_LOG kept: $good"
    else
        fail "RUST_LOG kept: $good: got [$result]"
    fi
done
for bad in '$(touch /tmp/x)' 'tivio=debug;reboot' '`id`' "a'b" 'tivio = debug' 'info|x' 'a\b'; do
    result=$(log_setting "$bad") || true
    if [ -z "$result" ] && grep -q 'warning: ignoring RUST_LOG' "$LOG_WORK/warnings" &&
        ! grep -Fq -- "$bad" "$LOG_WORK/warnings"; then
        pass "RUST_LOG rejected: $bad"
    else
        fail "RUST_LOG rejected: $bad: got [$result]"
    fi
done
result=$(log_setting "") || true
[ -z "$result" ] && [ ! -s "$LOG_WORK/warnings" ] &&
    pass "empty RUST_LOG is not written" || fail "empty RUST_LOG: got [$result]"
result=$(log_setting "tivio=debug" "") || true
[ -z "$result" ] && pass "a later empty RUST_LOG wins" || fail "later empty RUST_LOG: got [$result]"
result=$(log_setting '$(id)' "tivio=debug") || true
[ "$result" = "RUST_LOG=tivio=debug" ] && [ ! -s "$LOG_WORK/warnings" ] &&
    pass "only the effective RUST_LOG is checked" || fail "effective RUST_LOG: got [$result]"
grep -q '^tivio_check_log_setting "$work/all"$' "$INIT" &&
    pass "init checks RUST_LOG" || fail "init does not call tivio_check_log_setting"

if [ "$failures" -ne 0 ]; then
    echo "unit-aio-settings: $failures FAILED" >&2
    exit 1
fi
echo "unit-aio-settings: OK"
