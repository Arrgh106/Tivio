#!/bin/sh
# The environment each All-in-One service gets (aio/.../tivio-aio/service) is
# pinned in tests/unit-aio-env.expected. For three settings files and both
# proxy modes, the variables the service script exports for each service
# (run with stubs for common.sh, the image ENV and s6: it prints its
# environment instead of starting the program) must be exactly the ones
# listed there. A change that gives a service another variable, drops one or
# reads one from another key fails until the expected file is written again
# (./tests/unit-aio-env.sh --update) and its diff reviewed.
#
# The expected file was first written from the state in which this test
# compared every service with its service in the former compose.yml (all
# variables equal, apart from the loopback binds, data paths and HOME of the
# All-in-One image), so it carries that comparison forward.
#
# Three settings files: aio/defaults.env as shipped, one where every key has
# its own value (a variable read from the wrong key shows up), and one where
# every key is empty (the ${KEY:-default} defaults of the script). The
# runtime.env of each run is synthesized here from such a file: the keys init
# sets itself (POSTGRES_HOST, POSTGRES_PORT, TIVIO_CADDY_ADDRESS) get init's
# values, the proxy mode is set per run. init's layering, its derivation of
# the public settings and its allowlist are not covered here but in
# tests/unit-aio-settings.sh and tests/aio-config-hardening.sh.
#
# Also: every variable the service script reads is a documented setting (a
# key of aio/defaults.env), a secret (aio/lib/secrets.sh), one of init's own
# keys, set by the script itself or listed in NOT_SETTINGS below.
#
# Needs no containers. Run from the repository root: ./tests/unit-aio-env.sh
#   TIVIO_DEFAULTS=FILE   another defaults file (default aio/defaults.env)
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"
DEFAULTS=${TIVIO_DEFAULTS:-aio/defaults.env}
SERVICE_SCRIPT=aio/rootfs/usr/local/lib/tivio-aio/service
EXPECTED_FILE=tests/unit-aio-env.expected
update=0
[ "${1:-}" != "--update" ] || update=1

SERVICES="db auth rest storage imgproxy functions gateway tivio caddy"
# Keys init writes itself, after the settings (aio/.../tivio-aio/init).
INIT_KEYS="POSTGRES_HOST POSTGRES_PORT TIVIO_CADDY_ADDRESS"
# Variables the service script reads that are not settings: TIVIO_RUN
# (common.sh) and IMGPROXY_MALLOC (the ENV of the imgproxy image, which the
# script checks).
NOT_SETTINGS="TIVIO_RUN IMGPROXY_MALLOC"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-env.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

# The stubs: common.sh loads the test's runtime.env; notify prints the
# exported environment (s6-notifyoncheck would start the program).
mkdir -p "$WORK/image-env"
for image in db auth storage imgproxy caddy functions; do
    : > "$WORK/image-env/$image.env"
done
cat > "$WORK/common.sh" <<EOF
PATH=/usr/local/bin:/usr/bin:/bin
TIVIO_RUN=/run/tivio
die() { echo "service: \$*" >&2; exit 1; }
load_runtime_env() { . "$WORK/runtime.env"; }
notify() { exec env; }
EOF
sed \
    -e "s|^\. /usr/local/lib/tivio-aio/common\.sh\$|. $WORK/common.sh|" \
    -e "s|^image_env=.*|image_env=$WORK/image-env|" \
    -e 's|^notify() {$|notify_s6() {|' \
    "$SERVICE_SCRIPT" > "$WORK/service"
grep -q "^\. $WORK/common.sh\$" "$WORK/service" || { echo "service: common.sh line not found" >&2; exit 1; }
grep -q '^notify_s6() {$' "$WORK/service" || { echo "service: notify() not found" >&2; exit 1; }

# runtime_env SETTINGS: the runtime.env init would write (KEY='value').
runtime_env() {
    awk '
        /^[A-Za-z_][A-Za-z0-9_]*=/ {
            eq = index($0, "=")
            value = substr($0, eq + 1)
            gsub(/\047/, "\047\\\047\047", value)
            printf "%s=\047%s\047\n", substr($0, 1, eq - 1), value
        }
    ' "$1"
}

is_init_key() {
    for init_key in $INIT_KEYS; do
        [ "$1" = "$init_key" ] && return 0
    done
    return 1
}

# run LABEL SETTINGS MODE: the environment of every service, as lines
# "LABEL MODE SERVICE KEY=value", appended to $WORK/actual.
run() {
    label=$1
    settings=$2
    mode=$3
    {
        cat "$settings"
        printf 'TIVIO_PROXY_MODE=%s\n' "$mode"
        printf 'POSTGRES_HOST=db\nPOSTGRES_PORT=5432\n'
        if [ "$mode" = external ]; then
            printf 'TIVIO_CADDY_ADDRESS=:80\n'
        else
            printf 'TIVIO_CADDY_ADDRESS=%s\n' "$(grep '^TIVIO_DOMAIN=' "$settings" | tail -n 1 | cut -d= -f2-)"
        fi
    } > "$WORK/settings.env"
    runtime_env "$WORK/settings.env" > "$WORK/runtime.env"
    for service in $SERVICES; do
        env -i sh "$WORK/service" "$service" > "$WORK/aio.raw" || {
            echo "FAIL $label ($mode): the service script failed for $service" >&2
            exit 1
        }
        grep -Ev '^(PATH|PWD|SHLVL|_)=' "$WORK/aio.raw" | LC_ALL=C sort |
            sed "s|^|$label $mode $service |" >> "$WORK/actual"
    done
}

# The settings of aio/defaults.env without the proxy mode (set per run) and
# init's own keys; TIVIO_DOMAIN gets a value (the bundled edge proxy needs
# it).
grep -E '^[A-Za-z_][A-Za-z0-9_]*=' "$DEFAULTS" | while IFS= read -r line; do
    key=${line%%=*}
    [ "$key" != TIVIO_PROXY_MODE ] || continue
    is_init_key "$key" && continue
    printf '%s\n' "$line"
done > "$WORK/defaults.env"
grep -q '^TIVIO_DOMAIN=.' "$WORK/defaults.env" || printf 'TIVIO_DOMAIN=tivio.example.test\n' >> "$WORK/defaults.env"
# Every key its own value. Ports keep theirs, IMGPROXY_MALLOC the only value
# the AIO supports (malloc).
while IFS= read -r line; do
    key=${line%%=*}
    case "$key" in
        *_PORT|IMGPROXY_MALLOC) printf '%s\n' "$line" ;;
        *) printf '%s=value-of-%s\n' "$key" "$key" ;;
    esac
done < "$WORK/defaults.env" > "$WORK/distinct.env"
# Every key empty (but ports, IMGPROXY_MALLOC and the domain).
while IFS= read -r line; do
    key=${line%%=*}
    case "$key" in
        *_PORT|IMGPROXY_MALLOC|TIVIO_DOMAIN) printf '%s\n' "$line" ;;
        *) printf '%s=\n' "$key" ;;
    esac
done < "$WORK/defaults.env" > "$WORK/empty.env"

: > "$WORK/actual"
for mode in external bundled; do
    run defaults "$WORK/defaults.env" "$mode"
    run distinct "$WORK/distinct.env" "$mode"
    run empty "$WORK/empty.env" "$mode"
done

failures=0

# Every variable the script reads is accounted for.
. aio/lib/secrets.sh
known=" $(grep -E '^[A-Za-z_][A-Za-z0-9_]*=' "$DEFAULTS" | cut -d= -f1 | tr '\n' ' ') $TIVIO_SECRET_NAMES $INIT_KEYS $NOT_SETTINGS "
known="$known$(sed -n 's/^[[:space:]]*export[[:space:]]\{1,\}\([A-Z][A-Z0-9_]*\)=.*/\1/p' "$SERVICE_SCRIPT" | tr '\n' ' ')"
for read_key in $(grep -v '^[[:space:]]*#' "$SERVICE_SCRIPT" | grep -oE '\$\{?[A-Z][A-Z0-9_]*' | tr -d '${' | sort -u); do
    case "$known" in
        *" $read_key "*) continue ;;
    esac
    echo "FAIL the service script reads $read_key: not a setting of $DEFAULTS, a secret, one of init's keys or set by the script"
    failures=$((failures + 1))
done

# POSTGRES_PASSWORD (supabase_admin, postgres: superusers) reaches the
# database service only; every other service has its own role and password.
admin_leaks=$(grep -v '^[a-z]* [a-z]* db ' "$WORK/actual" | grep 'value-of-POSTGRES_PASSWORD' || true)
if [ -n "$admin_leaks" ]; then
    printf '%s\n' "$admin_leaks" | sed 's/^/FAIL POSTGRES_PASSWORD outside the database service: /'
    failures=$((failures + 1))
fi
grep -q '^distinct external db PGPASSWORD=value-of-POSTGRES_PASSWORD$' "$WORK/actual" || {
    echo "FAIL the database service does not get POSTGRES_PASSWORD"
    failures=$((failures + 1))
}

if [ "$update" -eq 1 ]; then
    {
        echo "# Written by ./tests/unit-aio-env.sh --update: SETTINGS MODE SERVICE KEY=value"
        echo "# (see the test). Review every changed line before committing it."
        cat "$WORK/actual"
    } > "$EXPECTED_FILE"
    echo "wrote $EXPECTED_FILE ($(wc -l < "$WORK/actual" | tr -d ' ') variables)"
else
    grep -v '^#' "$EXPECTED_FILE" > "$WORK/expected"
    if ! diff -u "$WORK/expected" "$WORK/actual" > "$WORK/diff"; then
        sed -n '3,$p' "$WORK/diff" | grep '^[-+]' |
            sed -e 's/^-/FAIL expected, but missing or changed: /' -e 's/^+/FAIL not expected: /'
        failures=$((failures + 1))
    fi
fi

if [ "$failures" -ne 0 ]; then
    echo "unit-aio-env: FAILED"
    exit 1
fi
echo "unit-aio-env: OK"
