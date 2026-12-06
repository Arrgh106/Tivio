#!/bin/sh

set -eu
# Run from the repository root against an All-in-One container: tests/lib/target.sh.
. "$(dirname "$0")/lib/target.sh"

command -v jq >/dev/null 2>&1 || { echo "jq is required" >&2; exit 1; }

env_value() {
    grep "^$1=" "$TIVIO_ENV_FILE" | head -n 1 | cut -d= -f2-
}

query() {
    tivio_exec db psql -U supabase_admin -d postgres -Atc "$1"
}

rpc() {
    token=$1
    function_name=$2
    body=$3
    curl --fail-with-body -sS \
        -X POST \
        -H "apikey: $anon_key" \
        -H "Authorization: Bearer $token" \
        -H "Content-Type: application/json" \
        --data "$body" \
        "$public_url/rest/v1/rpc/$function_name"
}

email="account-import-smoke-$(date -u +%s)@example.invalid"
password="Import-$(openssl rand -hex 12)"
object_name="account-import-smoke-$(date -u +%s).png"
public_url=$(env_value SUPABASE_PUBLIC_URL)
anon_key=$(env_value ANON_KEY)
service_role_key=$(env_value SERVICE_ROLE_KEY)
user_id=""

plugin_source_installed=0

# The official Nuvio backend still exports plugins (Tivio dropped them in
# migration 26) and its own format nuvio_account_backup (Tivio's is
# tivio_account_backup since migration 37). To stand in for it, the export
# of this server is wrapped for one import run: it adds a plugins section and
# count to the backup and sets Nuvio's format.
install_plugin_source() {
    query "ALTER FUNCTION public.sync_export_account_backup() RENAME TO sync_export_account_backup_smoke_orig;
CREATE FUNCTION public.sync_export_account_backup() RETURNS jsonb
    LANGUAGE sql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS \$\$
    SELECT jsonb_set(jsonb_set(jsonb_set(b, '{format}', '\"nuvio_account_backup\"'), '{data,plugins}',
             '[{\"profile_id\":1,\"url\":\"https://repo.example/plugins.json\",\"name\":\"A\",\"enabled\":true,\"sort_order\":0,\"repo_type\":\"nuvio\"},
               {\"profile_id\":1,\"url\":\"https://repo-b.example/plugins.json\",\"name\":\"B\",\"enabled\":true,\"sort_order\":1,\"repo_type\":null}]'),
           '{counts,plugins}', '2')
      FROM public.sync_export_account_backup_smoke_orig() AS b
\$\$;
REVOKE ALL ON FUNCTION public.sync_export_account_backup() FROM PUBLIC, anon;
GRANT EXECUTE ON FUNCTION public.sync_export_account_backup() TO authenticated;
NOTIFY pgrst, 'reload schema';" >/dev/null
    plugin_source_installed=1
}

remove_plugin_source() {
    if [ "$plugin_source_installed" -eq 1 ]; then
        query "DROP FUNCTION public.sync_export_account_backup();
ALTER FUNCTION public.sync_export_account_backup_smoke_orig() RENAME TO sync_export_account_backup;
NOTIFY pgrst, 'reload schema';" >/dev/null
        plugin_source_installed=0
    fi
}

cleanup() {
    remove_plugin_source || true
    curl -sS -o /dev/null \
        -X DELETE \
        -H "apikey: $service_role_key" \
        -H "Authorization: Bearer $service_role_key" \
        "$public_url/storage/v1/object/avatars/$object_name" || true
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

curl --fail-with-body -sS -o /dev/null \
    -X POST \
    -H "apikey: $service_role_key" \
    -H "Authorization: Bearer $service_role_key" \
    -H "Content-Type: image/png" \
    -H "x-upsert: true" \
    --data-binary '@assets/avatars/avatar_linear_red_v3.png' \
    "$public_url/storage/v1/object/avatars/$object_name"

avatar_url="$public_url/storage/v1/object/public/avatars/$object_name"
profile_payload=$(jq -cn --arg avatar_url "$avatar_url" '{
    p_profiles: [{
        profile_index: 1,
        name: "Imported Profile",
        avatar_color_hex: "#112233",
        uses_primary_addons: false,
        uses_primary_plugins: false,
        avatar_url: $avatar_url
    }],
    p_client_max_profiles: 6,
    p_origin_client_id: "account-import-smoke"
}')
rpc "$access_token" sync_push_profiles "$profile_payload" >/dev/null
rpc "$access_token" sync_push_library '{"p_items":[{"content_id":"tt-import-smoke","content_type":"movie","name":"Imported Movie","poster_shape":"POSTER","genres":["Drama"],"added_at":1760000000000}],"p_profile_id":1,"p_origin_client_id":"account-import-smoke"}' >/dev/null

# An add-on row of the account (new accounts get none since migration 37). A
# replace restore must preserve these exact values. While "Nur das
# Tivio-Add-on" holds, the insert is dropped and the set stays empty.
query "insert into public.addons (user_id, profile_id, url, name, enabled, sort_order) values ('$user_id', 1, 'https://addon.example.invalid/manifest.json', 'Imported Add-on', false, 10)" >/dev/null
source_addons=$(query "select coalesce(jsonb_agg(jsonb_build_array(profile_id, url, name, enabled, sort_order) order by profile_id, sort_order, url), '[]'::jsonb)::text from public.addons where user_id = '$user_id'")

printf '%s\n' "$password" | tivio_cli import-account \
    --source-url "$public_url" \
    --source-key "$anon_key" \
    --email "$email" \
    --yes

local_login=$(curl --fail-with-body -sS \
    -X POST \
    -H "apikey: $anon_key" \
    -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/token?grant_type=password")
local_access_token=$(printf '%s' "$local_login" | jq -er '.access_token')

profiles=$(rpc "$local_access_token" sync_pull_profiles '{}')
printf '%s' "$profiles" | jq -e --arg avatar_url "$avatar_url" \
    '.[] | select(.name == "Imported Profile" and .avatar_url == $avatar_url)' >/dev/null
library=$(rpc "$local_access_token" sync_pull_library '{"p_profile_id":1,"p_limit":100,"p_offset":0}')
printf '%s' "$library" | jq -e '.[] | select(.content_id == "tt-import-smoke" and .name == "Imported Movie")' >/dev/null
restored_addons=$(query "select coalesce(jsonb_agg(jsonb_build_array(profile_id, url, name, enabled, sort_order) order by profile_id, sort_order, url), '[]'::jsonb)::text from public.addons where user_id = '$user_id'")
[ "$restored_addons" = "$source_addons" ] || {
    echo "clean restore did not preserve the exported addon set" >&2
    exit 1
}
curl --fail -sS -o /dev/null -H "apikey: $anon_key" "$avatar_url"

echo "OK  official account import, login recreation, data restore, and Storage copy"

# An official backup with plugins: the import goes through, the plugins are
# skipped (and reported), the rest is restored as before.
install_plugin_source
sleep 1 # PostgREST reloads its schema cache asynchronously
import_output=$(printf '%s\n' "$password" | tivio_cli import-account \
    --source-url "$public_url" \
    --source-key "$anon_key" \
    --email "$email" \
    --yes)
remove_plugin_source
printf '%s\n' "$import_output" | grep -q "Plugins are not imported, Tivio has none: 2 skipped." || {
    echo "import with plugins did not report the skipped plugins: $import_output" >&2
    exit 1
}
if printf '%s\n' "$import_output" | grep -q "^  plugins:"; then
    echo "import with plugins listed them as account data: $import_output" >&2
    exit 1
fi
[ "$(query "select to_regclass('public.plugins') is null")" = "t" ] || {
    echo "a plugins table exists after the import" >&2
    exit 1
}
local_login=$(curl --fail-with-body -sS \
    -X POST \
    -H "apikey: $anon_key" \
    -H "Content-Type: application/json" \
    --data "{\"email\":\"$email\",\"password\":\"$password\"}" \
    "$public_url/auth/v1/token?grant_type=password")
local_access_token=$(printf '%s' "$local_login" | jq -er '.access_token')
library=$(rpc "$local_access_token" sync_pull_library '{"p_profile_id":1,"p_limit":100,"p_offset":0}')
printf '%s' "$library" | jq -e '.[] | select(.content_id == "tt-import-smoke")' >/dev/null
restored_addons=$(query "select coalesce(jsonb_agg(jsonb_build_array(profile_id, url, name, enabled, sort_order) order by profile_id, sort_order, url), '[]'::jsonb)::text from public.addons where user_id = '$user_id'")
[ "$restored_addons" = "$source_addons" ] || {
    echo "import with plugins did not preserve the addon set" >&2
    exit 1
}

echo "OK  official account import with plugins: plugins skipped, the rest restored"
