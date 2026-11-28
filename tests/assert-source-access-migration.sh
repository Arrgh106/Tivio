#!/usr/bin/env bash
# Checks the data takeover of migration 14 (spec "Konten, Quellen und
# Verteilung", clarification 2) on seeded data: a throwaway database with
# migrations up to 13, old-model rows, then migration 14.
# Uses its own container (tivio-migtest on 127.0.0.1:55433) and removes it.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export TIVIO_TESTDB_NAME=${TIVIO_MIGTEST_NAME:-tivio-migtest}
export TIVIO_TESTDB_PORT=${TIVIO_MIGTEST_PORT:-55433}
export TIVIO_TESTDB_UNTIL=00000000000013
TESTDB="$ROOT/services/tivio/scripts/test-db.sh"
export MSYS_NO_PATHCONV=1

psql_admin() {
    docker exec -i "$TIVIO_TESTDB_NAME" psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
}

fail() { echo "FAIL $*" >&2; exit 1; }
ok() { echo "OK   $*"; }

"$TESTDB" down
trap '"$TESTDB" down' EXIT
"$TESTDB" up >/dev/null

[ "$(psql_admin -Atc "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000014')")" = "f" ] \
    || fail "migration 14 already applied"

# Old model: a1 is an instance admin, a2 and a3 are not.
psql_admin -q >/dev/null <<'SQL'
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 'mig-a1@example.test'),
  ('00000000-0000-0000-0000-0000000000a2', 'mig-a2@example.test'),
  ('00000000-0000-0000-0000-0000000000a3', 'mig-a3@example.test');
INSERT INTO tivio.instance_admins (user_id) VALUES ('00000000-0000-0000-0000-0000000000a1');

INSERT INTO tivio.sources (id, owner_user_id, type, name, public_url, secret_enc) VALUES
  -- Jellyfin of a2 with admin key: the key stays on the source.
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a2', 'jellyfin', 'JF', 'https://jf.test', '\xaa01'),
  -- Xtream of a2 with source-wide login.
  ('00000000-0000-0000-0000-0000000000b2', '00000000-0000-0000-0000-0000000000a2', 'xtream', 'XT', 'https://xt.test', '\xbb02'),
  -- Plex of the admin a1.
  ('00000000-0000-0000-0000-0000000000b3', '00000000-0000-0000-0000-0000000000a1', 'plex', 'PX', 'https://px.test', NULL);

INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, sort_order, credential_enc) VALUES
  -- JF: profile 1 with own access, profile 2 without (dropped).
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a2', 1, 3, '\xcc01'),
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a2', 2, 0, NULL),
  -- XT: profile 1 on the source-wide login, profile 3 with own access.
  ('00000000-0000-0000-0000-0000000000b2', '00000000-0000-0000-0000-0000000000a2', 1, 0, NULL),
  ('00000000-0000-0000-0000-0000000000b2', '00000000-0000-0000-0000-0000000000a2', 3, 0, '\xcc03'),
  -- PX: the admin's profile 1 with own access.
  ('00000000-0000-0000-0000-0000000000b3', '00000000-0000-0000-0000-0000000000a1', 1, 0, '\xcc04'),
  -- PX through an accepted offer in a3's profile 2 (offers go: dropped).
  ('00000000-0000-0000-0000-0000000000b3', '00000000-0000-0000-0000-0000000000a3', 2, 0, NULL);
INSERT INTO tivio.source_offers (source_id, to_user_id, state, credential_enc) VALUES
  ('00000000-0000-0000-0000-0000000000b3', '00000000-0000-0000-0000-0000000000a3', 'accepted', '\xdd01');
SQL

psql_admin -q >/dev/null < "$ROOT/database/migrations/00000000000014_source_access.sql"
ok "migration 14 applied to seeded data"

check() {
    local name=$1 expected=$2 actual
    actual=$(psql_admin -Atc "$3")
    [ "$actual" = "$expected" ] || fail "$name: expected '$expected', got '$actual'"
    ok "$name"
}

check "status: admin source accepted, others private" \
    "JF|private PX|accepted XT|private" \
    "select string_agg(name || '|' || status, ' ' order by name) from tivio.sources"

check "Jellyfin admin key stays on the source" "\\xaa01" \
    "select secret_enc from tivio.sources where name = 'JF'"

check "accesses with label, ciphertext, AAD and grant" \
    "JF|Profil 1|\\xcc01|profile_source:00000000-0000-0000-0000-0000000000b1:00000000-0000-0000-0000-0000000000a2:1|a2
PX|Profil 1|\\xcc04|profile_source:00000000-0000-0000-0000-0000000000b3:00000000-0000-0000-0000-0000000000a1:1|a1
XT|Profil 3|\\xcc03|profile_source:00000000-0000-0000-0000-0000000000b2:00000000-0000-0000-0000-0000000000a2:3|a2
XT|Standard|\\xbb02|source:00000000-0000-0000-0000-0000000000b2|a2" \
    "select s.name || '|' || a.label || '|' || a.credential_enc::text || '|' || a.legacy_aad || '|'
            || right(a.granted_to::text, 2)
       from tivio.source_accesses a join tivio.sources s on s.id = a.source_id
      order by s.name, a.label"

check "assignments point to the taken-over accesses" \
    "JF|a2|1|Profil 1|3
PX|a1|1|Profil 1|0
XT|a2|1|Standard|0
XT|a2|3|Profil 3|0" \
    "select s.name || '|' || right(ps.user_id::text, 2) || '|' || ps.profile_index || '|' || a.label
            || '|' || ps.sort_order
       from tivio.profile_sources ps
       join tivio.sources s on s.id = ps.source_id
       join tivio.source_accesses a on a.id = ps.access_id
      order by s.name, ps.profile_index"

check "assignments without access and through offers are gone" "0" \
    "select count(*) from tivio.profile_sources
      where (source_id = '00000000-0000-0000-0000-0000000000b1' and profile_index = 2)
         or user_id = '00000000-0000-0000-0000-0000000000a3'"

check "offers, offer state and per-profile credential are gone" "0|0|0" \
    "select (select count(*) from information_schema.tables where table_schema = 'tivio' and table_name = 'source_offers')
         || '|' || (select count(*) from pg_type t join pg_namespace n on n.oid = t.typnamespace
                     where n.nspname = 'tivio' and t.typname = 'offer_state')
         || '|' || (select count(*) from information_schema.columns where table_schema = 'tivio'
                     and table_name = 'profile_sources' and column_name = 'credential_enc')"

check "migration 14 recorded" "t" \
    "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000014')"

psql_admin -q >/dev/null < "$ROOT/database/migrations/00000000000015_xtream_login_in_accesses.sql"
ok "migration 15 applied"

check "migration 15 recorded" "t"     "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000015')"

check "Xtream login only in the access, Jellyfin admin key stays" "JF|\xaa01 XT|-" \
    "select string_agg(name || '|' || coalesce(secret_enc::text, '-'), ' ' order by name)
       from tivio.sources where type in ('jellyfin', 'xtream')"

check "the access Standard keeps its ciphertext" "\xbb02" \
    "select a.credential_enc from tivio.source_accesses a join tivio.sources s on s.id = a.source_id
      where s.name = 'XT' and a.label = 'Standard'"

echo "source access migration checks passed"
