#!/bin/sh
# Unit test for the names in the Compose files: project "tivio", volumes
# "tivio_*", proxy network "tivio-proxy" and the gateway alias "tivio-gateway".
# Needs `docker compose config` and jq (or node), but no running containers.
set -eu

REPO=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tivio-compose-names.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

command -v docker >/dev/null 2>&1 || fail "docker is required"
docker compose version >/dev/null 2>&1 || fail "docker compose is required"

# jq expression evaluator over stdin; falls back to node for local runs
# where jq is missing. Only simple paths are used (.a.b["c"]).
if command -v jq >/dev/null 2>&1; then
    query() { jq -r "$1"; }
elif command -v node >/dev/null 2>&1; then
    query() { node -e '
        let s = ""; process.stdin.on("data", d => s += d).on("end", () => {
            const j = JSON.parse(s);
            const expr = process.argv[1];
            let v;
            if (expr === ".name") v = j.name;
            else if (expr === ".volumes[\"storage-data\"].name") v = j.volumes["storage-data"].name;
            else if (expr === ".volumes[\"db-config\"].name") v = j.volumes["db-config"].name;
            else if (expr === ".volumes[\"deno-cache\"].name") v = j.volumes["deno-cache"].name;
            else if (expr === ".networks.proxy.name") v = j.networks.proxy.name;
            else if (expr === "[.volumes[].name] | join(\",\")")
                v = Object.values(j.volumes || {}).map(x => x.name).join(",");
            else if (expr === ".services.caddy.networks.proxy.aliases | sort | join(\",\")")
                v = j.services.caddy.networks.proxy.aliases.slice().sort().join(",");
            else { console.error("unsupported expression " + expr); process.exit(2); }
            console.log(v);
        });' "$1"; }
else
    fail "jq or node is required"
fi

# new_env DIR: a project copy with a generated .env.
new_env() {
    dir="$WORK/$1"
    mkdir -p "$dir/scripts" "$dir/volumes"
    cp "$REPO"/compose*.yml "$REPO/.env.example" "$dir/"
    cp "$REPO/scripts/generate-secrets.sh" "$dir/scripts/"
    cp -R "$REPO/volumes/." "$dir/volumes/"
    cp "$dir/.env.example" "$dir/.env"
    (cd "$dir" && sh scripts/generate-secrets.sh >/dev/null)
}

# resolve DIR FILE...: resolved configuration as JSON, with a clean environment.
resolve() {
    dir=$1
    shift
    args=""
    for f in "$@"; do args="$args -f $f"; done
    # shellcheck disable=SC2086
    (cd "$dir" && env -u COMPOSE_FILE -u COMPOSE_PROJECT_NAME -u TIVIO_PROXY_NETWORK \
        docker compose $args config --format json)
}

expect() {
    label=$1
    want=$2
    got=$3
    [ "$got" = "$want" ] || fail "$label: expected '$want', got '$got'"
}

# no_nuvio_vars LABEL JSON: the resolved configuration names no NUVIO_* setting.
no_nuvio_vars() {
    label=$1
    hits=$(printf '%s' "$2" | grep -o 'NUVIO_[A-Z0-9_]*' | sort -u || true)
    [ -z "$hits" ] || fail "$label: resolved config names $hits"
}

# all_volumes_prefixed LABEL PREFIX JSON: every named volume of the resolved
# configuration must start with PREFIX_ (no fixed list, so a newly added
# volume with its own name fails here).
all_volumes_prefixed() {
    label=$1
    prefix=$2
    names=$(printf '%s' "$3" | query '[.volumes[].name] | join(",")')
    [ -n "$names" ] || fail "$label: no named volumes found"
    for n in $(printf '%s' "$names" | tr ',' ' '); do
        case "$n" in
            "${prefix}_"*) ;;
            *) fail "$label: volume '$n' does not carry the prefix '${prefix}_'" ;;
        esac
    done
}

new_env fresh
fresh=$(resolve "$WORK/fresh" compose.yml compose.external-proxy.yml)
expect "project name" tivio "$(printf '%s' "$fresh" | query '.name')"
expect "storage volume" tivio_storage-data "$(printf '%s' "$fresh" | query '.volumes["storage-data"].name')"
expect "db-config volume" tivio_db-config "$(printf '%s' "$fresh" | query '.volumes["db-config"].name')"
expect "deno-cache volume" tivio_deno-cache "$(printf '%s' "$fresh" | query '.volumes["deno-cache"].name')"
expect "proxy network" tivio-proxy "$(printf '%s' "$fresh" | query '.networks.proxy.name')"
expect "gateway aliases" tivio-gateway \
    "$(printf '%s' "$fresh" | query '.services.caddy.networks.proxy.aliases | sort | join(",")')"
for combo in "compose.yml compose.local.yml" "compose.yml compose.production.yml" "compose.yml compose.external-proxy.yml"; do
    # shellcheck disable=SC2086
    resolved=$(resolve "$WORK/fresh" $combo)
    expect "project name [$combo]" tivio "$(printf '%s' "$resolved" | query '.name')"
    all_volumes_prefixed "[$combo]" tivio "$resolved"
    no_nuvio_vars "[$combo]" "$resolved"
done

# .env.example itself must default to the Tivio network name.
grep -qx 'TIVIO_PROXY_NETWORK=tivio-proxy' "$REPO/.env.example" || fail ".env.example proxy network is not tivio-proxy"
grep -q 'backup_id="tivio-' "$REPO/tivio" || fail "new backups are not named tivio-*"

echo "unit-compose-names: OK"
