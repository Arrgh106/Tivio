#!/usr/bin/env bash
# Checks migration 19 (Root account, spec "Root-Konto") on seeded data: a
# throwaway database with migrations up to 18, an instance admin with an
# accepted source granted to another account, then migration 19 (twice).
# No account keeps administration rights; accounts, sources, accesses,
# grants, assignments and the audit log stay as they were.
# Uses its own container (tivio-migtest on 127.0.0.1:55433) and removes it.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export TIVIO_TESTDB_NAME=${TIVIO_MIGTEST_NAME:-tivio-migtest}
export TIVIO_TESTDB_PORT=${TIVIO_MIGTEST_PORT:-55433}
export TIVIO_TESTDB_UNTIL=00000000000018
TESTDB="$ROOT/services/tivio/scripts/test-db.sh"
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

[ "$(psql_admin -Atc "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000019')")" = "f" ] \
    || fail "migration 19 already applied"

# State 18: a1 is an instance admin (like the operator's account), a2 is not.
# a1's Plex is accepted (admin sources always were) and one of its accesses
# is granted to a2 and assigned to a2's profile 1; a2 has a private source.
psql_admin -q >/dev/null <<'SQL'
INSERT INTO auth.users (id, email) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 'mig-a1@example.test'),
  ('00000000-0000-0000-0000-0000000000a2', 'mig-a2@example.test');
INSERT INTO tivio.instance_admins (user_id) VALUES ('00000000-0000-0000-0000-0000000000a1');
INSERT INTO tivio.sources (id, owner_user_id, type, name, public_url, internal_url, status) VALUES
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a1', 'plex', 'PX',
   'https://px.test', 'http://192.168.3.28:32400', 'accepted'),
  ('00000000-0000-0000-0000-0000000000b2', '00000000-0000-0000-0000-0000000000a2', 'plex', 'P2',
   'https://p2.test', NULL, 'private');
INSERT INTO tivio.source_accesses (id, source_id, label, credential_enc, granted_to, granted_at) VALUES
  ('00000000-0000-0000-0000-0000000000d1', '00000000-0000-0000-0000-0000000000b1', 'gast', '\xcc01',
   '00000000-0000-0000-0000-0000000000a2', now()),
  ('00000000-0000-0000-0000-0000000000d2', '00000000-0000-0000-0000-0000000000b1', 'eigen', '\xcc02',
   '00000000-0000-0000-0000-0000000000a1', now());
INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id) VALUES
  ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000a2', 1,
   '00000000-0000-0000-0000-0000000000d1');
INSERT INTO tivio.audit_log (actor_user_id, action, target) VALUES
  ('00000000-0000-0000-0000-0000000000a1', 'access.grant', 'access:00000000-0000-0000-0000-0000000000d1');
SQL

snapshot() {
    psql_admin -Atc "
      select (select string_agg(id || '|' || coalesce(owner_user_id::text, '-') || '|' || status
                                || '|' || coalesce(internal_url, '-'), ' ' order by id) from tivio.sources)
          || ' # ' || (select string_agg(id || '|' || label || '|' || credential_enc::text || '|'
                                || coalesce(granted_to::text, '-'), ' ' order by id) from tivio.source_accesses)
          || ' # ' || (select string_agg(source_id || '|' || user_id || '|' || profile_index || '|' || access_id,
                                ' ' order by source_id, user_id, profile_index) from tivio.profile_sources)
          || ' # ' || (select count(*) from auth.users)"
}
before=$(snapshot)

psql_admin -q >/dev/null < "$ROOT/database/migrations/00000000000019_root_account.sql"
ok "migration 19 applied"
# Forward-only, but safe to run again (e.g. an interrupted start).
psql_admin -q >/dev/null 2>&1 < "$ROOT/database/migrations/00000000000019_root_account.sql" \
    || fail "migration 19 is not idempotent"
ok "migration 19 applied a second time"

check "migration 19 recorded" "t" \
    "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000019')"

check "no admin flag left" "t" "select to_regclass('tivio.instance_admins') is null"

[ "$(snapshot)" = "$before" ] || fail "sources, accesses, grants or assignments changed: $before -> $(snapshot)"
ok "sources (owner, status), accesses, grants and assignments unchanged"

check "the former admin's source stays an account source" \
    "00000000-0000-0000-0000-0000000000a1|accepted" \
    "select owner_user_id || '|' || status from tivio.sources where name = 'PX'"

check "no Root account and no Root session yet (set up on first start)" "0|0" \
    "select (select count(*) from tivio_private.root_account) || '|' || (select count(*) from tivio_private.root_sessions)"

check "earlier audit entries are entries of accounts" \
    "00000000-0000-0000-0000-0000000000a1|user|access.grant" \
    "select actor_user_id || '|' || actor_kind || '|' || action from tivio.audit_log"

check "sources may belong to Root now (owner NULL)" "YES" \
    "select is_nullable from information_schema.columns
      where table_schema = 'tivio' and table_name = 'sources' and column_name = 'owner_user_id'"

echo "root account migration checks passed"
