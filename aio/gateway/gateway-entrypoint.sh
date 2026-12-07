#!/bin/sh
# Starts the API gateway (Caddy with aio/gateway/Caddyfile). The keys are
# written into the Caddyfile as matcher values, so they must be plain JWTs.
# Opaque sb_ API keys were translated by the former Kong gateway; this
# gateway does not support them and refuses to start instead of silently
# rejecting them.
set -eu

die() {
    echo "gateway: $*" >&2
    exit 1
}

for name in ANON_KEY SERVICE_ROLE_KEY SUPABASE_PUBLIC_URL TIVIO_PUBLIC_URL; do
    eval "value=\${$name:-}"
    [ -n "$value" ] || die "$name is not set"
done

for name in ANON_KEY SERVICE_ROLE_KEY; do
    eval "value=\${$name}"
    case "$value" in
        *[!A-Za-z0-9._-]*) die "$name is not a JWT (HS256 key, see aio/lib/secrets.sh)" ;;
    esac
done

case "$SUPABASE_PUBLIC_URL" in
    *[[:space:]\"{}\`]*) die "SUPABASE_PUBLIC_URL contains characters that are not allowed in a URL" ;;
esac

# The discovery publishes TIVIO_PUBLIC_URL as addon_origin: scheme://host[:port]
# without a path (as init derives it).
case "$TIVIO_PUBLIC_URL" in
    http://*|https://*) ;;
    *) die "TIVIO_PUBLIC_URL must start with http:// or https://" ;;
esac
case "${TIVIO_PUBLIC_URL#*://}" in
    */*|*[!A-Za-z0-9.:-]*|"") die "TIVIO_PUBLIC_URL must be scheme://host[:port] without a path" ;;
esac

if [ -n "${SUPABASE_PUBLISHABLE_KEY:-}" ] || [ -n "${SUPABASE_SECRET_KEY:-}" ]; then
    die "opaque API keys (SUPABASE_PUBLISHABLE_KEY, SUPABASE_SECRET_KEY) are not supported; leave both empty (container variables, /config/overrides.env)"
fi

exec caddy run --config /etc/caddy/Caddyfile --adapter caddyfile
