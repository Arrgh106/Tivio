#!/usr/bin/env bash
# Throwaway Postgres for Tivio integration tests.
#   test-db.sh up    start container tivio-testdb on 127.0.0.1:55432 and apply all migrations
#   test-db.sh down  remove the container
#   test-db.sh url   print the connection URL of the tivio_app role
#   test-db.sh admin-url  print the superuser URL (tests create auth.users rows with it)
# TIVIO_TESTDB_NAME and TIVIO_TESTDB_PORT override the container name and port
# (e.g. a second, empty database for the screenshots in scripts/screenshots/).
# TIVIO_TESTDB_UNTIL=<version> stops after that migration (migration tests).
set -euo pipefail

NAME=${TIVIO_TESTDB_NAME:-tivio-testdb}
PORT=${TIVIO_TESTDB_PORT:-55432}
UNTIL=${TIVIO_TESTDB_UNTIL:-}
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
# Same Postgres image as the db service: the pin in versions.env.
IMAGE=$(sed -n 's/^DB_IMAGE=//p' "$ROOT/versions.env")
[ -n "$IMAGE" ] || { echo "DB_IMAGE is missing in versions.env" >&2; exit 1; }
# Docker Desktop on Windows needs native paths for bind mounts.
if ! WROOT=$(cd "$ROOT" && pwd -W 2>/dev/null); then WROOT=$ROOT; fi
export MSYS_NO_PATHCONV=1

admin_psql() {
    docker exec -i "$NAME" psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres "$@"
}

# Readiness goes over TCP: the temporary server of the entrypoint's init phase
# listens on the unix socket only, so a unix-socket query can succeed just
# before that server is shut down and replaced by the real one.
baseline_applied() {
    [ "$(admin_psql -h 127.0.0.1 -Atqc "select exists(select 1 from tivio_migrations.schema_migrations where version = '00000000000000')" 2>/dev/null || true)" = "t" ]
}

up() {
    if docker ps -a --format '{{.Names}}' | grep -qx "$NAME"; then
        echo "$NAME already exists; run '$0 down' first" >&2
        exit 1
    fi

    # Same init scripts and environment as the db service of the image
    # (aio/Dockerfile, aio/rootfs/usr/local/lib/tivio-aio/service).
    docker run -d --name "$NAME" \
        -p "127.0.0.1:$PORT:5432" \
        -e POSTGRES_HOST=/var/run/postgresql \
        -e PGPORT=5432 -e POSTGRES_PORT=5432 \
        -e PGPASSWORD=test -e POSTGRES_PASSWORD=test \
        -e PGDATABASE=postgres -e POSTGRES_DB=postgres \
        -e JWT_SECRET=test-jwt-secret-with-at-least-32-characters \
        -e JWT_EXP=7200 \
        -v "$WROOT/aio/db/webhooks.sql:/docker-entrypoint-initdb.d/init-scripts/98-webhooks.sql:ro" \
        -v "$WROOT/aio/db/roles.sql:/docker-entrypoint-initdb.d/init-scripts/99-roles.sql:ro" \
        -v "$WROOT/aio/db/jwt.sql:/docker-entrypoint-initdb.d/init-scripts/99-jwt.sql:ro" \
        -v "$WROOT/aio/db/_supabase.sql:/docker-entrypoint-initdb.d/migrations/97-_supabase.sql:ro" \
        -v "$WROOT/aio/db/logs.sql:/docker-entrypoint-initdb.d/migrations/99-logs.sql:ro" \
        -v "$WROOT/database/migrations/00000000000000_baseline.sql:/docker-entrypoint-initdb.d/migrations/99999999990000-tivio-baseline.sql:ro" \
        -v "$WROOT/database/migrations/00000000000001_auth_trigger.sql:/docker-entrypoint-initdb.d/migrations/99999999990001-tivio-auth-trigger.sql:ro" \
        "$IMAGE" \
        postgres -c config_file=/etc/postgresql/postgresql.conf -c log_min_messages=fatal >/dev/null

    # Ready once init is done: same condition as the image's readiness check.
    for _ in $(seq 1 120); do
        baseline_applied && break
        sleep 2
    done
    if ! baseline_applied; then
        echo "database did not become ready" >&2
        docker logs --tail 40 "$NAME" >&2
        exit 1
    fi

    # The storage and auth services are not part of the test database; stand in
    # for the tables that migrations 2 and 6 expect them to have created.
    admin_psql -q >/dev/null <<'SQL'
CREATE SCHEMA IF NOT EXISTS storage;
CREATE TABLE IF NOT EXISTS storage.buckets (
    id text PRIMARY KEY, name text NOT NULL, public boolean DEFAULT false,
    file_size_limit bigint, allowed_mime_types text[]);
CREATE TABLE IF NOT EXISTS storage.objects (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(), bucket_id text, name text);
ALTER TABLE storage.objects ENABLE ROW LEVEL SECURITY;
CREATE TABLE IF NOT EXISTS auth.sessions (id uuid PRIMARY KEY DEFAULT gen_random_uuid());
ALTER TABLE auth.users ADD COLUMN IF NOT EXISTS banned_until timestamptz;
ALTER TABLE auth.users ADD COLUMN IF NOT EXISTS email_confirmed_at timestamptz;
ALTER TABLE auth.users ADD COLUMN IF NOT EXISTS deleted_at timestamptz;
SQL

    # Remaining migrations in order, like `tivio migrate`.
    for migration in "$ROOT"/database/migrations/*.sql; do
        version=$(basename "$migration")
        version=${version%%_*}
        if [ -n "$UNTIL" ] && [[ "$version" > "$UNTIL" ]]; then
            break
        fi
        applied=$(admin_psql -Atqc "select exists(select 1 from tivio_migrations.schema_migrations where version = '$version')")
        [ "$applied" = "t" ] && continue
        echo "Applying $(basename "$migration")"
        admin_psql -q < "$migration" >/dev/null
    done

    admin_psql -qc "ALTER ROLE tivio_app WITH PASSWORD 'test'" >/dev/null
    echo "ready: $(url)"
}

down() {
    docker rm -f -v "$NAME" >/dev/null 2>&1 || true
}

url() {
    echo "postgres://tivio_app:test@127.0.0.1:$PORT/postgres"
}

admin_url() {
    echo "postgres://supabase_admin:test@127.0.0.1:$PORT/postgres"
}

case "${1:-}" in
    up) up ;;
    down) down ;;
    url) url ;;
    admin-url) admin_url ;;
    *) echo "usage: $0 up|down|url|admin-url" >&2; exit 2 ;;
esac
