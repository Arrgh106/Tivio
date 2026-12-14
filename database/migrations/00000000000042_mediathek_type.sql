BEGIN;

-- Source type `mediathek` (docs/superpowers/specs/2026-12-13-mediathek-quelle-design.md).
--
-- Only the new enum value, in a file of its own: Postgres refuses to use a
-- value in the transaction that added it, and the next migration (43) has
-- indexes and checks that name 'mediathek'. This file commits first.

ALTER TYPE tivio.source_type ADD VALUE IF NOT EXISTS 'mediathek';

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000042')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;
