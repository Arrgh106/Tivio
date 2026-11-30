BEGIN;

-- supabase/postgres 17.12 changed three things that its initialisation
-- migrations only apply to a new database. This brings installations created
-- with an older image and new ones to the same state, with the API of both
-- as before.

-- supautils.privileged_role (supautils.conf of the image) is now
-- supabase_privileged_role instead of postgres; upstream creates the role in
-- 20260211120934_supabase_privileged_role, on a new database only. Without
-- it, postgres loses the privileged-role rights on an older installation.
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'supabase_privileged_role') THEN
        CREATE ROLE supabase_privileged_role;
        GRANT supabase_privileged_role TO postgres;
        IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'supabase_etl_admin') THEN
            GRANT supabase_privileged_role TO supabase_etl_admin;
        END IF;
    END IF;
END
$$;

-- API requests (the role authenticator) keep the libraries every
-- installation so far loads: safeupdate alone (upstream
-- 20220118070449_enable-safeupdate-postgrest). A new database gets
-- "supautils, safeupdate" (upstream
-- 20260413000000_fix-authenticator-session-preload-libraries); Tivio keeps
-- the API sessions as they are, on old and new installations alike.
ALTER ROLE authenticator SET session_preload_libraries = safeupdate;

-- A new database no longer has pg_graphql (upstream
-- 20260421000000_pg_graphql-off-by-default); /graphql/v1 then answers
-- "pg_graphql extension is not enabled.". Tivio keeps it enabled, as every
-- installation created before has it. The CREATE EXTENSION event trigger of
-- the Supabase initialisation creates graphql_public.graphql again.
CREATE EXTENSION IF NOT EXISTS pg_graphql;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000017')
ON CONFLICT (version) DO NOTHING;

COMMIT;
