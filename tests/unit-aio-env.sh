#!/bin/sh
# The environment each All-in-One service gets (aio/.../tivio-aio/service, a
# hand-written mirror of compose.yml) must stay the one of its Compose
# service. For the same settings file, this compares per service:
#   Compose:  docker compose config (compose.yml + compose.external-proxy.yml
#             or compose.production.yml for caddy)
#   AIO:      the variables the service script exports, run with stubs for
#             common.sh, the image ENV and s6 (it prints its environment
#             instead of starting the program)
# Every difference must be listed in EXPECTED below, with its reason; a new
# variable in compose.yml without the AIO counterpart (or the other way
# round) fails.
#
# Three settings files: .env.example as shipped, one where every key has
# its own value (a variable read from the wrong key shows up), and one where
# every key is empty (the ${KEY:-default} defaults of both sides; the AIO
# always has every .env.example key, init layers that file first).
#
# Needs docker compose (no containers are started) and jq. Run from the
# repository root: ./tests/unit-aio-env.sh
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"
command -v jq >/dev/null 2>&1 || { echo "jq is required" >&2; exit 1; }

SERVICES="db auth rest storage imgproxy functions gateway tivio caddy"

# SERVICE KEY: allowed to differ or to exist on one side only (reason).
EXPECTED='
db PGDATA                         AIO: data directory under /config (Compose: the image default)
auth GOTRUE_API_HOST              loopback only (Compose: 0.0.0.0 in its own network)
auth HOME                         AIO: no home for the service user
rest PGRST_SERVER_HOST            loopback only (Compose: the image default, all addresses)
rest HOME                         AIO: no home for the service user
storage SERVER_HOST               loopback only (Compose: the image default)
storage LD_LIBRARY_PATH           AIO: the C++ runtime copied from the Storage image
storage HOME                      AIO: no home for the service user
imgproxy IMGPROXY_BIND            loopback only (Compose: :5001)
imgproxy IMGPROXY_LOCAL_FILESYSTEM_ROOT  AIO: a root that holds only the Storage files (Compose: / of a container with only them)
imgproxy HOME                     AIO: no home for the service user
functions HOME                    AIO: Deno cache under /config (Compose: /root/.cache/deno volume)
gateway HOME                      AIO: no home for the service user
gateway XDG_DATA_HOME             AIO: Caddy state of the gateway under /run/tivio
gateway XDG_CONFIG_HOME           AIO: Caddy state of the gateway under /run/tivio
gateway TIVIO_GATEWAY_BIND_OPTION AIO: the gateway listens on loopback only
tivio HOME                        AIO: no home for the service user
tivio TIVIO_LISTEN                loopback only (Compose: the image default)
caddy HOME                        AIO: no home for the service user
caddy XDG_DATA_HOME               AIO: ACME data under /config/caddy (Compose: /data volume)
caddy XDG_CONFIG_HOME             AIO: Caddy config under /config/caddy (Compose: /config volume)
'

WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-aio-env.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

expected() {
    printf '%s\n' "$EXPECTED" | awk -v s="$1" -v k="$2" '$1 == s && $2 == k { found = 1 } END { exit !found }'
}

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
    aio/rootfs/usr/local/lib/tivio-aio/service > "$WORK/service"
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

failures=0
# compare LABEL SETTINGS MODE
compare() {
    label=$1
    settings=$2
    mode=$3
    case "$mode" in
        external) edge=compose.external-proxy.yml ;;
        bundled) edge=compose.production.yml ;;
    esac
    { cat "$settings"; printf 'TIVIO_PROXY_MODE=%s\n' "$mode"; } > "$WORK/settings.env"
    if [ "$mode" = external ]; then
        printf 'TIVIO_CADDY_ADDRESS=:80\n' >> "$WORK/settings.env"
    else
        printf 'TIVIO_CADDY_ADDRESS=%s\n' "$(grep '^TIVIO_DOMAIN=' "$WORK/settings.env" | tail -n 1 | cut -d= -f2-)" >> "$WORK/settings.env"
    fi
    runtime_env "$WORK/settings.env" > "$WORK/runtime.env"
    env -i PATH="$PATH" HOME="${HOME:-/root}" ${DOCKER_HOST:+DOCKER_HOST="$DOCKER_HOST"} \
        COMPOSE_ENV_FILES="versions.env,$WORK/settings.env" TIVIO_PROXY_PORT=18080 \
        docker compose -f compose.yml -f "$edge" config --format json > "$WORK/compose.json" 2> "$WORK/compose.err" || {
        cat "$WORK/compose.err" >&2
        echo "FAIL $label: docker compose config" >&2
        exit 1
    }
    for service in $SERVICES; do
        jq -r --arg s "$service" '.services[$s].environment // {} | to_entries[] | "\(.key)=\(.value // "")"' \
            "$WORK/compose.json" | sort > "$WORK/compose.$service"
        env -i sh "$WORK/service" "$service" > "$WORK/aio.raw" || {
            echo "FAIL $label: the service script failed for $service" >&2
            exit 1
        }
        grep -Ev '^(PATH|PWD|SHLVL|_)=' "$WORK/aio.raw" | sort > "$WORK/aio.$service"
        keys=$(cut -d= -f1 "$WORK/compose.$service" "$WORK/aio.$service" | sort -u)
        for key in $keys; do
            compose_line=$(grep "^$key=" "$WORK/compose.$service" || true)
            aio_line=$(grep "^$key=" "$WORK/aio.$service" || true)
            [ "$compose_line" = "$aio_line" ] && continue
            expected "$service" "$key" && continue
            failures=$((failures + 1))
            if [ -z "$compose_line" ]; then
                echo "FAIL $label: $service: $key only in the AIO"
            elif [ -z "$aio_line" ]; then
                echo "FAIL $label: $service: $key only in compose"
            else
                echo "FAIL $label: $service: $key differs: compose [${compose_line#*=}] aio [${aio_line#*=}]"
            fi
        done
    done
    echo "checked $label ($mode)"
}

# 1. .env.example as shipped (the defaults of a new installation).
grep -E '^[A-Za-z_][A-Za-z0-9_]*=' .env.example | grep -v '^TIVIO_PROXY_MODE=' > "$WORK/example.env"
grep -q '^TIVIO_DOMAIN=.' "$WORK/example.env" || printf 'TIVIO_DOMAIN=tivio.example.test\n' >> "$WORK/example.env"
# 2. Every key its own value. Ports keep theirs (Compose publishes some of
#    them), IMGPROXY_MALLOC the only value the AIO supports (malloc).
while IFS= read -r line; do
    key=${line%%=*}
    case "$key" in
        *_PORT|IMGPROXY_MALLOC) printf '%s\n' "$line" ;;
        *) printf '%s=value-of-%s\n' "$key" "$key" ;;
    esac
done < "$WORK/example.env" > "$WORK/distinct.env"
# 3. Every key empty (but ports, IMGPROXY_MALLOC and the domain, which the
#    bundled edge proxy needs).
while IFS= read -r line; do
    key=${line%%=*}
    case "$key" in
        *_PORT|IMGPROXY_MALLOC|TIVIO_DOMAIN) printf '%s\n' "$line" ;;
        *) printf '%s=\n' "$key" ;;
    esac
done < "$WORK/example.env" > "$WORK/empty.env"

for mode in external bundled; do
    compare ".env.example" "$WORK/example.env" "$mode"
    compare "distinct values" "$WORK/distinct.env" "$mode"
    compare "empty values" "$WORK/empty.env" "$mode"
done

# Every allowed difference must still exist (a stale entry hides nothing,
# but it misleads).
printf '%s\n' "$EXPECTED" | awk 'NF { print $1, $2 }' | while read -r service key; do
    grep -q "^$key=" "$WORK/aio.$service" "$WORK/compose.$service" ||
        echo "FAIL stale EXPECTED entry: $service $key"
done > "$WORK/stale"
if [ -s "$WORK/stale" ]; then
    cat "$WORK/stale"
    failures=$((failures + 1))
fi

if [ "$failures" -ne 0 ]; then
    echo "unit-aio-env: FAILED"
    exit 1
fi
echo "unit-aio-env: OK"
