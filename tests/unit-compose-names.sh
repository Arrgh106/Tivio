#!/bin/sh
# Unit test for the Tivio rename in the Compose files: project name, volume
# names (new installs "tivio", old installs keep "nuvio"), proxy network and
# gateway aliases. Needs `docker compose config` and jq (or node), but no
# running containers.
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
    (cd "$dir" && env -u COMPOSE_FILE -u COMPOSE_PROJECT_NAME -u TIVIO_VOLUME_PREFIX \
        -u TIVIO_PROXY_NETWORK docker compose $args config --format json)
}

expect() {
    label=$1
    want=$2
    got=$3
    [ "$got" = "$want" ] || fail "$label: expected '$want', got '$got'"
}

# Names of settings that are app values and may keep the NUVIO_ spelling.
ALLOWLIST='NUVIO_SYNC|NUVIO_CLIENTS'

no_legacy_vars() {
    label=$1
    json=$2
    hits=$(printf '%s' "$json" | grep -o 'NUVIO_[A-Z0-9_]*' | sort -u \
        | grep -vxE "$ALLOWLIST" || true)
    [ -z "$hits" ] || fail "$label: resolved config still names $hits"
}

# all_volumes_prefixed LABEL PREFIX JSON: every named volume of the resolved
# configuration must start with PREFIX_ (no fixed list, so a newly added,
# unpinned volume fails here).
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

# --- new install ------------------------------------------------------------
new_env fresh
fresh=$(resolve "$WORK/fresh" compose.yml compose.external-proxy.yml)
expect "fresh project name" tivio "$(printf '%s' "$fresh" | query '.name')"
expect "fresh storage volume" tivio_storage-data "$(printf '%s' "$fresh" | query '.volumes["storage-data"].name')"
expect "fresh db-config volume" tivio_db-config "$(printf '%s' "$fresh" | query '.volumes["db-config"].name')"
expect "fresh deno-cache volume" tivio_deno-cache "$(printf '%s' "$fresh" | query '.volumes["deno-cache"].name')"
expect "fresh proxy network" tivio-proxy "$(printf '%s' "$fresh" | query '.networks.proxy.name')"
expect "fresh gateway aliases" nuvio-gateway,tivio-gateway \
    "$(printf '%s' "$fresh" | query '.services.caddy.networks.proxy.aliases | sort | join(",")')"
no_legacy_vars "fresh external" "$fresh"
no_legacy_vars "fresh local" "$(resolve "$WORK/fresh" compose.yml compose.local.yml)"
no_legacy_vars "fresh bundled" "$(resolve "$WORK/fresh" compose.yml compose.production.yml)"
for combo in "compose.yml compose.local.yml" "compose.yml compose.production.yml" "compose.yml compose.external-proxy.yml"; do
    # shellcheck disable=SC2086
    all_volumes_prefixed "fresh [$combo]" tivio "$(resolve "$WORK/fresh" $combo)"
done

# .env.example itself must default to the new names.
grep -qx 'TIVIO_VOLUME_PREFIX=tivio' "$REPO/.env.example" || fail ".env.example volume prefix is not tivio"
grep -qx 'TIVIO_PROXY_NETWORK=tivio-proxy' "$REPO/.env.example" || fail ".env.example proxy network is not tivio-proxy"

# --- old install (settings as written by the migration) ---------------------
new_env legacy
printf 'TIVIO_VOLUME_PREFIX=nuvio\nTIVIO_PROXY_NETWORK=nuvio-proxy\n' >> "$WORK/legacy/.env"
# Later assignments win, so drop the example defaults to keep the file honest.
grep -v '^TIVIO_VOLUME_PREFIX=tivio$\|^TIVIO_PROXY_NETWORK=tivio-proxy$' "$WORK/legacy/.env" > "$WORK/legacy/.env.new"
mv "$WORK/legacy/.env.new" "$WORK/legacy/.env"
legacy=$(resolve "$WORK/legacy" compose.yml compose.external-proxy.yml)
expect "legacy project name" tivio "$(printf '%s' "$legacy" | query '.name')"
expect "legacy storage volume" nuvio_storage-data "$(printf '%s' "$legacy" | query '.volumes["storage-data"].name')"
expect "legacy db-config volume" nuvio_db-config "$(printf '%s' "$legacy" | query '.volumes["db-config"].name')"
expect "legacy deno-cache volume" nuvio_deno-cache "$(printf '%s' "$legacy" | query '.volumes["deno-cache"].name')"
expect "legacy proxy network" nuvio-proxy "$(printf '%s' "$legacy" | query '.networks.proxy.name')"
expect "legacy gateway aliases" nuvio-gateway,tivio-gateway \
    "$(printf '%s' "$legacy" | query '.services.caddy.networks.proxy.aliases | sort | join(",")')"
for combo in "compose.yml compose.local.yml" "compose.yml compose.production.yml" "compose.yml compose.external-proxy.yml"; do
    # shellcheck disable=SC2086
    all_volumes_prefixed "legacy [$combo]" nuvio "$(resolve "$WORK/legacy" $combo)"
done


# --- launcher: legacy project removal and backup ids ------------------------
grep -q 'com.docker.compose.project=nuvio' "$REPO/tivio" || fail "launcher does not look for the legacy project"
grep -q 'docker compose -p nuvio down --remove-orphans' "$REPO/tivio" || fail "launcher does not remove the legacy project"
grep -q 'compose -p nuvio down.* -v' "$REPO/tivio" && fail "legacy removal must never use -v"
grep -q 'backup_id="tivio-' "$REPO/tivio" || fail "new backups are not named tivio-*"
# Every start path calls the retirement first.
for fn in start_stack backup restore; do
    sed -n "/^$fn() {/,/^}/p" "$REPO/tivio" | grep -q 'retire_legacy_project' \
        || fail "$fn does not retire the legacy project"
done

echo "unit-compose-names: OK"
