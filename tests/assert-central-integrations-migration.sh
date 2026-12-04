#!/usr/bin/env bash
# Checks migration 27 (central integrations) on seeded data: a throwaway
# database with migrations up to 26, an account with two device states (TV of
# profile 1, phone of profile 2) and a TMDB key, then migration 27 (twice).
# Both device states are in tivio.integration_seen as introduced (they
# existed before the introduction); a device state created between the two
# runs is not (a second run seeds nothing). The device states and the key
# stay as they were; tivio.profile_tmdb_key is replaced by
# tivio.profile_tmdb_keys.
# Uses its own container (tivio-migtest on 127.0.0.1:55433) and removes it.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export TIVIO_TESTDB_NAME=${TIVIO_MIGTEST_NAME:-tivio-migtest}
export TIVIO_TESTDB_PORT=${TIVIO_MIGTEST_PORT:-55433}
export TIVIO_TESTDB_UNTIL=00000000000026
TESTDB="$ROOT/services/tivio/scripts/test-db.sh"
MIGRATION="$ROOT/database/migrations/00000000000027_central_integrations.sql"
export MSYS_NO_PATHCONV=1

psql_admin() {
    docker exec -i "$TIVIO_TESTDB_NAME" psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
}

fail() { echo "FAIL $*" >&2; exit 1; }
ok() { echo "OK   $*"; }

check() {
    local name=$1 expected=$2 actual
    actual=$(psql_admin -Atc "$3")
    [ "$actual" = "$expected" ] || fail "$name: expected '$expected', got '$actual'"
    ok "$name"
}

"$TESTDB" down
trap '"$TESTDB" down' EXIT
"$TESTDB" up >/dev/null

[ "$(psql_admin -Atc "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000027')")" = "f" ] \
    || fail "migration 27 already applied"

# State 26: account a9 with profiles 1 and 2; TV state of profile 1, phone
# state of profile 2, a TMDB key in profile 1.
psql_admin -q >/dev/null <<'SQL' || fail "seeding the state of migration 26"
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a9', 'mig-a9@example.test');
INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
VALUES ('00000000-0000-0000-0000-0000000000a9', 1, 1, 'Eins'),
       ('00000000-0000-0000-0000-0000000000a9', 2, 2, 'Zwei');
INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json, updated_at) VALUES
  ('00000000-0000-0000-0000-0000000000a9', 1, 'tv', '{"features":{"a":1}}', '2026-06-01T00:00:00Z'),
  ('00000000-0000-0000-0000-0000000000a9', 2, 'mobile', '{"features":{"b":2}}', '2026-06-02T00:00:00Z');
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000a9', 1, 'tmdb', '{"api_key":"mig-k1"}');
SQL

snapshot() {
    psql_admin -Atc "
      select (select string_agg(profile_id || '|' || platform || '|' || settings_json::text || '|' || updated_at, ' '
                                order by profile_id, platform)
                from public.profile_settings_blobs)
          || ' # ' || (select string_agg(profile_id || '|' || provider || '|' || credential_json::text, ' '
                                order by profile_id, provider)
                from public.provider_credentials)"
}
before=$(snapshot)

psql_admin -q >/dev/null < "$MIGRATION"
ok "migration 27 applied"

check "migration 27 recorded" "t" \
    "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000027')"

check "both device states seen as introduced" "1|tv|true 2|mobile|true" \
    "select string_agg(profile_id || '|' || platform || '|' || introduced, ' ' order by profile_id)
       from tivio.integration_seen where user_id = '00000000-0000-0000-0000-0000000000a9'"

# A device state that appears after the introduction is new, also when the
# migration runs again (e.g. an interrupted start).
psql_admin -q >/dev/null <<'SQL' || fail "adding a device state after migration 27"
INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json) VALUES
  ('00000000-0000-0000-0000-0000000000a9', 2, 'tv', '{}');
SQL
psql_admin -q >/dev/null 2>&1 < "$MIGRATION" || fail "migration 27 is not idempotent"
ok "migration 27 applied a second time"

check "a second run seeds no new device state" "1|tv|true 2|mobile|true" \
    "select string_agg(profile_id || '|' || platform || '|' || introduced, ' ' order by profile_id)
       from tivio.integration_seen where user_id = '00000000-0000-0000-0000-0000000000a9'"
check "the new device state is listed unseen" "1|tv|true 2|mobile|true 2|tv|false" \
    "select string_agg(profile_id || '|' || platform || '|' || seen, ' ' order by profile_id, platform)
       from tivio.integration_blobs() where user_id = '00000000-0000-0000-0000-0000000000a9'"

psql_admin -q >/dev/null <<'SQL' || fail "removing the device state added for the second run"
DELETE FROM public.profile_settings_blobs
 WHERE user_id = '00000000-0000-0000-0000-0000000000a9' AND profile_id = 2 AND platform = 'tv';
SQL
[ "$(snapshot)" = "$before" ] || fail "device states or keys changed: $before -> $(snapshot)"
ok "device states and keys unchanged"

check "profile_tmdb_key replaced by profile_tmdb_keys" "true|mig-k1|mig-k1" \
    "select (to_regprocedure('tivio.profile_tmdb_key(uuid,integer)') is null)
         || '|' || coalesce(k.own, '-') || '|' || coalesce(k.primary_key, '-')
       from tivio.profile_tmdb_keys('00000000-0000-0000-0000-0000000000a9', 1) as k"

check "no standards, keys or ledger after the migration" "0|0|0" \
    "select (select count(*) from tivio.integration_standards) || '|'
         || (select count(*) from tivio.integration_standard_keys) || '|'
         || (select count(*) from tivio.integration_ledger)"

check "ledger entries carry when they were first and last recorded" \
    "created_at|timestamp with time zone|NO|now() last_at|timestamp with time zone|NO|now()" \
    "select string_agg(column_name || '|' || data_type || '|' || is_nullable || '|' || column_default,
                       ' ' order by column_name)
       from information_schema.columns
      where table_schema = 'tivio' and table_name = 'integration_ledger'
        and column_name in ('created_at', 'last_at')"

echo "central integrations migration checks passed"
