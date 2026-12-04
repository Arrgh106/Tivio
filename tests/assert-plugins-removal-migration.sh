#!/usr/bin/env bash
# Checks migration 26 (plugins removed) on seeded data: a throwaway database
# with migrations up to 25, an account with plugins (pushed by an app, so
# with an audit entry) and a profile that used profile 1's plugins, then
# migration 26 (twice). The plugins table, its sync functions and audit
# entries are gone; profiles, add-ons and the profile flag column stay (the
# flag is false); account export, restore (also of an old backup with a
# plugins section), overview and profile deletion work without the table.
# Uses its own container (tivio-migtest on 127.0.0.1:55433) and removes it.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export TIVIO_TESTDB_NAME=${TIVIO_MIGTEST_NAME:-tivio-migtest}
export TIVIO_TESTDB_PORT=${TIVIO_MIGTEST_PORT:-55433}
export TIVIO_TESTDB_UNTIL=00000000000025
TESTDB="$ROOT/services/tivio/scripts/test-db.sh"
MIGRATION="$ROOT/database/migrations/00000000000026_remove_plugins.sql"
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

[ "$(psql_admin -Atc "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000026')")" = "f" ] \
    || fail "migration 26 already applied"

# State 25: account p1 with profiles 1 and 2; profile 2 uses profile 1's
# add-ons and plugins. Profile 1 has a plugin pushed by an app (audit entry
# with surface 'plugins'), profile 2 one of its own.
psql_admin -q >/dev/null <<'SQL' || fail "seeding the state of migration 25"
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a7', 'mig-a7@example.test');
INSERT INTO public.profiles (user_id, profile_index, profile_id, name, uses_primary_addons, uses_primary_plugins)
VALUES ('00000000-0000-0000-0000-0000000000a7', 1, 1, 'Eins', false, false),
       ('00000000-0000-0000-0000-0000000000a7', 2, 2, 'Zwei', true, true);
INSERT INTO public.plugins (user_id, profile_id, url, name, enabled, sort_order, repo_type)
VALUES ('00000000-0000-0000-0000-0000000000a7', 2, 'https://repo-b.example/plugins.json', 'B', true, 0, 'nuvio');
BEGIN;
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000a7', true);
SET LOCAL ROLE authenticated;
SELECT public.sync_push_plugins('[{"url":"https://repo.example/plugins.json","name":"A","enabled":true}]'::jsonb, 1);
COMMIT;
SQL

check "seed: two plugins, one plugin audit entry, profile 2 uses profile 1's plugins" "2|1|true" \
    "select (select count(*) from public.plugins) || '|'
         || (select count(*) from public.sync_push_audit_logs where surface = 'plugins') || '|'
         || (select uses_primary_plugins from public.profiles where profile_index = 2)"

snapshot() {
    psql_admin -Atc "
      select (select string_agg(profile_index || '|' || name || '|' || uses_primary_addons, ' ' order by profile_index)
                from public.profiles)
          || ' # ' || (select string_agg(profile_id || '|' || url || '|' || enabled, ' ' order by profile_id, url)
                from public.addons)"
}
before=$(snapshot)

psql_admin -q >/dev/null < "$MIGRATION"
ok "migration 26 applied"
# Forward-only, but safe to run again (e.g. an interrupted start).
psql_admin -q >/dev/null 2>&1 < "$MIGRATION" || fail "migration 26 is not idempotent"
ok "migration 26 applied a second time"

check "migration 26 recorded" "t" \
    "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000026')"

check "plugins table gone" "t" "select to_regclass('public.plugins') is null"

check "no sync_push_plugins left (both overloads)" "0" \
    "select count(*) from pg_proc where proname like '%plugin%' and pronamespace = 'public'::regnamespace"

check "no function reads or writes a plugins table or section" "" \
    "select string_agg(p.oid::regprocedure::text, ', ')
       from pg_proc p join pg_namespace n on n.oid = p.pronamespace
      where n.nspname in ('public', 'tivio', 'tivio_private') and p.prosrc ~ '\mplugins\M'"

check "no plugin audit entries; the surface check no longer allows them" "0|false" \
    "select (select count(*) from public.sync_push_audit_logs where surface = 'plugins') || '|'
         || (select pg_get_constraintdef(oid) like '%plugins%' from pg_constraint
              where conname = 'sync_push_audit_logs_surface_check')"

check "profile flag kept as a column, now false everywhere" "f" \
    "select bool_or(uses_primary_plugins) from public.profiles"

[ "$(snapshot)" = "$before" ] || fail "profiles or add-ons changed: $before -> $(snapshot)"
ok "profiles (name, shared add-ons) and add-ons unchanged"

# The account functions work without the table (as the account, rolled back).
psql_admin -q >/dev/null <<'SQL' || fail "account functions after migration 26"
BEGIN;
SELECT set_config('request.jwt.claim.sub', '00000000-0000-0000-0000-0000000000a7', true);
SET LOCAL ROLE authenticated;
DO $$
DECLARE
  v_backup jsonb;
  v_result jsonb;
BEGIN
  IF public.get_sync_overview() ? 'plugins' THEN
    RAISE EXCEPTION 'FAIL get_sync_overview still counts plugins';
  END IF;
  v_backup := public.sync_export_account_backup();
  IF v_backup->'data' ? 'plugins' OR v_backup->'counts' ? 'plugins' THEN
    RAISE EXCEPTION 'FAIL the account export still has a plugins section';
  END IF;
  -- An old backup (made before migration 26) with plugins and the flag.
  v_backup := jsonb_set(
    jsonb_set(v_backup, '{data,plugins}',
      '[{"profile_id":1,"url":"https://repo.example/plugins.json","name":"A","enabled":true,"sort_order":0,"repo_type":"nuvio"}]'),
    '{data,profiles,1,uses_primary_plugins}', 'true');
  v_result := public.sync_restore_account_backup(v_backup, 'replace');
  IF v_result->'counts' ? 'plugins' OR (v_result->'counts'->>'profiles')::int <> 2 THEN
    RAISE EXCEPTION 'FAIL restore of an old backup: %', v_result;
  END IF;
END $$;
RESET ROLE;
DO $$
BEGIN
  IF (SELECT uses_primary_plugins FROM public.profiles WHERE profile_index = 2) THEN
    RAISE EXCEPTION 'FAIL the restore brought back a profile flag for plugins';
  END IF;
  PERFORM public.delete_profile_scoped_data('00000000-0000-0000-0000-0000000000a7', 2);
END $$;
ROLLBACK;
SQL
ok "overview, export, restore of an old backup and profile cleanup work without plugins"

echo "plugins removal migration checks passed"
