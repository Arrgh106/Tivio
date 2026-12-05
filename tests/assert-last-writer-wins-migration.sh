#!/usr/bin/env bash
# Checks migration 29 (rollout versions, "wer zuletzt ändert, gewinnt") on
# seeded data: a throwaway database with migrations up to 28, two accounts
# with standards, ledger entries and keys as Weg B left them, then migration
# 29 (twice). Every standard gets a version; the current standard counts as
# delivered exactly where Tivio had distributed it (its value is in the
# ledger of that profile and device) or the profile holds the standard key,
# so nothing distributed before is written again; the ledger stays.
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
# profile 1.
#  - Standard "lang" set at 10:00 (de; it was de before, then en, then de
#    again). TV and phone write it differently (hashes h-tv-de, h-mob-de).
#    Tivio distributed it after 10:00 to b1/1 (TV, phone) and b1/2 (TV; the
#    app changed it afterwards). b1/2's phone only got en (h-mob-en) and
#    never de: still pending. b2/1's TV got de once, before en (08:00):
#    the value is in its ledger, so delivered.
#  - Standard "other" set at 12:00; Tivio distributed only the value before
#    it (11:00): nobody has the current one.
#  - "gone": in the ledger, no standard any more.
#  - Standard key tmdb (mig-k1): distributed to b1/1; b1/2 got an older key
#    but holds mig-k1 itself; b2/1 got the older key and holds its own.
#  - Standard key mdblist removed by Root earlier (no row).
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
INSERT INTO tivio.integration_ledger (user_id, profile_id, platform, setting_id, value_hash, created_at, last_at) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 1, 'tv',     'lang',  'h-tv-de',  '2026-12-04T10:05:00Z', '2026-12-04T10:05:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'mobile', 'lang',  'h-mob-de', '2026-12-04T10:06:00Z', '2026-12-04T10:06:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'tv',     'lang',  'h-tv-de',  '2026-12-04T10:05:00Z', '2026-12-04T10:05:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'mobile', 'lang',  'h-mob-en', '2026-12-04T09:00:00Z', '2026-12-04T09:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'tv',     'lang',  'h-tv-de',  '2026-12-04T08:00:00Z', '2026-12-04T08:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'tv',     'lang',  'h-tv-en',  '2026-12-04T09:00:00Z', '2026-12-04T09:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'tv',     'other', 'h-tv-x',   '2026-12-04T11:00:00Z', '2026-12-04T11:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'tv',     'gone',  'h-tv-g',   '2026-12-04T11:00:00Z', '2026-12-04T11:00:00Z'),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'keys',   'tmdb',  encode(extensions.digest('mig-k1', 'sha256'), 'hex'), now(), now()),
  ('00000000-0000-0000-0000-0000000000b1', 2, 'keys',   'tmdb',  encode(extensions.digest('mig-k0', 'sha256'), 'hex'), now(), now()),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'keys',   'tmdb',  encode(extensions.digest('mig-k0', 'sha256'), 'hex'), now(), now()),
  ('00000000-0000-0000-0000-0000000000b1', 1, 'keys',   'mdblist', encode(extensions.digest('mig-md', 'sha256'), 'hex'), now(), now());
INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json) VALUES
  ('00000000-0000-0000-0000-0000000000b1', 2, 'tmdb', '{"api_key":" mig-k1 "}'),
  ('00000000-0000-0000-0000-0000000000b2', 1, 'tmdb', '{"api_key":"mig-own"}');
SQL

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
expected="b1/1/keys/tmdb=current b1/1/mobile/lang=current b1/1/tv/lang=current b1/2/keys/tmdb=current b1/2/tv/lang=current b2/1/tv/lang=current"
check "the current standard counts as delivered where it was distributed or held" "$expected" "$delivered_query"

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
    "b1/1/keys/tmdb=current b1/1/mobile/lang=current b1/1/tv/lang=current b1/2/keys/tmdb=current b1/2/tv/lang=current" \
    "$delivered_query"
check "a second run keeps the versions" "$versions_before" \
    "select string_agg(version::text, ',' order by setting_id) from tivio.integration_standards"

check "a new standard takes a higher version" "t" \
    "with n as (insert into tivio.integration_standards (setting_id, value) values ('new', '1') returning version)
     select (select version from n) > (select max(version) from (select version from tivio.integration_standards
                                        union all select version from tivio.integration_standard_keys) as v)"

echo "last writer wins migration checks passed"
