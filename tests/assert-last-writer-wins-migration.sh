#!/usr/bin/env bash
# Checks migration 29 (rollout versions, "wer zuletzt ändert, gewinnt") on
# seeded data: a throwaway database with migrations up to 28, two accounts
# with standards, ledger entries and keys as Weg B left them, then migration
# 29 (twice). Every standard gets a version; the update changes nothing:
# every device state Tivio has seen and every existing profile counts as
# delivered at the current version of every standard value and key
# (tombstones too), whatever it holds or the ledger says. A device state
# not seen yet stays new. Device states, keys and the ledger stay as they
# were.
# Uses its own container (tivio-migtest on 127.0.0.1:55433) and removes it.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export TIVIO_TESTDB_NAME=${TIVIO_MIGTEST_NAME:-tivio-migtest}
export TIVIO_TESTDB_PORT=${TIVIO_MIGTEST_PORT:-55433}
export TIVIO_TESTDB_UNTIL=00000000000028
TESTDB="$ROOT/services/tivio/scripts/test-db.sh"
MIGRATION="$ROOT/database/migrations/00000000000029_last_writer_wins.sql"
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

[ "$(psql_admin -Atc "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000029')")" = "f" ] \
    || fail "migration 29 already applied"

# State 28 (Weg B): account b1 with profiles 1 and 2, account b2 with
# profile 1. Standards "lang" and "other", standard key tmdb and a key row
# for mdblist (removed by Root after migration 29 would be a tombstone; here
# a plain key). Seen device states: b1/1 TV and phone, b1/2 TV and phone
# (its phone holds a value differing from the standard: the app was last),
# b2/1 TV. b2/1's phone exists but was never seen: it stays new. The ledger
# holds entries that would have mattered under Weg B; they do not now.
psql_admin -q >/dev/null <<'SQL' || fail "seeding the state of migration 28"
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 'mig-b1@example.test'),
  ('00000000-0000-0000-0000-0000000000b2', 'mig-b2@example.test');
INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
VALUES ('00000000-0000-0000-0000-0000000000b1', 1, 1, 'Eins'),
       ('00000000-0000-0000-0000-0000000000b1', 2, 2, 'Zwei'),
       ('00000000-0000-0000-0000-0000000000b2', 1, 1, 'Eins');
INSERT INTO tivio.integration_standards (setting_id, value, updated_at) VALUES
  ('lang', '"de"', '2026-12-04T10:00:00Z'),
  ('other', 'true', '2026-12-04T12:00:00Z');
INSERT INTO tivio.integration_standard_keys (provider, sealed, key_hash) VALUES
  ('tmdb', '\x00', encode(extensions.digest('mig-k1', 'sha256'), 'hex'));
INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json, updated_at) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 1, 'tv',     '{"lang":"de"}', '2026-12-04T10:05:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'mobile', '{"lang":"de"}', '2026-12-04T10:05:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'tv',     '{"lang":"de"}', '2026-12-04T10:05:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'mobile', '{"lang":"en"}', '2026-12-04T13:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'tv',     '{}',            '2026-12-04T09:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'mobile', '{}',            '2026-12-04T14:00:00Z');
INSERT INTO tivio.integration_seen (user_id, profile_id, platform, introduced) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 1, 'tv', true),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'mobile', false),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'tv', true),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'mobile', false),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'tv', true);
INSERT INTO tivio.integration_ledger (user_id, profile_id, platform, setting_id, value_hash, created_at, last_at) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 1, 'tv',   'lang', 'h-tv-de', '2026-12-04T10:05:00Z', '2026-12-04T10:05:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'mobile', 'lang', 'h-mob-en', '2026-12-04T09:00:00Z', '2026-12-04T09:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'keys', 'tmdb', encode(extensions.digest('mig-k0', 'sha256'), 'hex'), now(), now());
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 2, 'tmdb', '{"api_key":"mig-own"}');
SQL

snapshot() {
    psql_admin -Atc "
      select (select string_agg(user_id || '|' || profile_id || '|' || platform || '|' || settings_json::text || '|' || updated_at, ' '
                                order by user_id, profile_id, platform)
                from public.profile_settings_blobs)
          || ' # ' || (select string_agg(user_id || '|' || profile_id || '|' || provider || '|' || credential_json::text, ' '
                                order by user_id, profile_id, provider)
                from public.provider_credentials)"
}
before=$(snapshot)
ledger_before=$(psql_admin -Atc "select count(*) || '|' || md5(string_agg(t::text, ',' order by t::text)) from tivio.integration_ledger as t")

psql_admin -q >/dev/null < "$MIGRATION"
ok "migration 29 applied"

check "migration 29 recorded" "t" \
    "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000029')"

check "every standard and key has a distinct version, keys not removed" "3|3|0" \
    "select (select count(*) from (select version from tivio.integration_standards
                                   union all select version from tivio.integration_standard_keys) as v) || '|'
         || (select count(distinct version) from (select version from tivio.integration_standards
                                   union all select version from tivio.integration_standard_keys) as v) || '|'
         || (select count(*) from tivio.integration_standard_keys where removed or sealed is null)"

delivered_query="select coalesce(string_agg(right(d.user_id::text, 2) || '/' || d.profile_id || '/' || d.platform || '/' || d.setting_id
                                  || '=' || case when d.version = coalesce(s.version, k.version) then 'current' else d.version::text end,
                                  ' ' order by d.user_id, d.profile_id, d.platform, d.setting_id), '')
                   from tivio.integration_delivered as d
                   left join tivio.integration_standards as s on d.platform <> 'keys' and s.setting_id = d.setting_id
                   left join tivio.integration_standard_keys as k on d.platform = 'keys' and k.provider = d.setting_id"
expected="b1/1/keys/tmdb=current b1/1/mobile/lang=current b1/1/mobile/other=current b1/1/tv/lang=current b1/1/tv/other=current"
expected="$expected b1/2/keys/tmdb=current b1/2/mobile/lang=current b1/2/mobile/other=current b1/2/tv/lang=current b1/2/tv/other=current"
expected="$expected b2/1/keys/tmdb=current b2/1/tv/lang=current b2/1/tv/other=current"
check "every seen device state and every profile has the current versions; the unseen one stays new" "$expected" "$delivered_query"

[ "$(snapshot)" = "$before" ] || fail "device states or keys changed: $before -> $(snapshot)"
ok "device states and keys unchanged"

# b1/2's phone holds "en" (the app changed it after Root's last save): it
# counts as delivered, so no round writes "de" back.
check "a seen state differing from the standard counts as delivered" "en|true" \
    "select b.settings_json->>'lang' || '|' || exists(select 1 from tivio.integration_delivered as d
                                                    join tivio.integration_standards as s on s.setting_id = d.setting_id
                                                   where d.user_id = b.user_id and d.profile_id = 2 and d.platform = 'mobile'
                                                     and d.setting_id = 'lang' and d.version = s.version)
       from public.profile_settings_blobs as b
      where b.user_id = '00000000-0000-0000-0000-0000000000b1' and b.profile_id = 2 and b.platform = 'mobile'"

[ "$(psql_admin -Atc "select count(*) || '|' || md5(string_agg(t::text, ',' order by t::text)) from tivio.integration_ledger as t")" = "$ledger_before" ] \
    || fail "the ledger changed"
ok "ledger kept unchanged"

# A second run (e.g. an interrupted start) takes nothing over again: a row
# removed in between stays removed, versions stay.
versions_before=$(psql_admin -Atc "select string_agg(version::text, ',' order by setting_id) from tivio.integration_standards")
psql_admin -q >/dev/null <<'SQL' || fail "removing a delivered row between the runs"
DELETE FROM tivio.integration_delivered
 WHERE user_id = '00000000-0000-0000-0000-0000000000b2' AND platform = 'tv';
SQL
psql_admin -q >/dev/null 2>&1 < "$MIGRATION" || fail "migration 29 is not idempotent"
ok "migration 29 applied a second time"
check "a second run takes nothing over" \
    "${expected% b2/1/tv/lang=current b2/1/tv/other=current}" \
    "$delivered_query"
check "a second run keeps the versions" "$versions_before" \
    "select string_agg(version::text, ',' order by setting_id) from tivio.integration_standards"

check "a new standard takes a higher version" "t" \
    "with n as (insert into tivio.integration_standards (setting_id, value) values ('new', '1') returning version)
     select (select version from n) > (select max(version) from (select version from tivio.integration_standards
                                        union all select version from tivio.integration_standard_keys) as v)"

echo "last writer wins migration checks passed"
