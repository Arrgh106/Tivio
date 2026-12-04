BEGIN;

-- Tivio: keys only Tivio itself uses (TVDB API key, optional PIN). Unlike the
-- integration keys of migration 27 they are never distributed to profiles or
-- apps. The value is sealed by Tivio (AAD tivio_key:{name}), never stored in
-- plain text.
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

CREATE TABLE IF NOT EXISTS tivio.tivio_keys (
    name text PRIMARY KEY CHECK (name ~ '^[a-z0-9_]+$'),
    sealed bytea NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.tivio_keys TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000028')
ON CONFLICT (version) DO NOTHING;

COMMIT;
